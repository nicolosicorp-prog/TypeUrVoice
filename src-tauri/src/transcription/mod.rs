pub mod cloud;
pub mod language;
pub mod live;
pub mod local;
pub mod model_hashes;
pub mod models;
#[cfg(feature = "local-whisper")]
pub mod whisper_cache;

use anyhow::Result;
use crate::state::{Engine, Settings};

#[derive(Debug, Clone)]
pub struct TranscriptionResult {
    pub text: String,
    pub language: String,
    /// Set when a language was requested (shortcut or Settings) but the audio
    /// was clearly in another one. `text` is then in `language` (what was
    /// spoken) and holds the requested language, which the pipeline translates into.
    pub requested_language: Option<String>,
}

/// Whether to transcribe in the detected language instead of the one the user
/// asked for. Forcing Whisper to the wrong language makes it write a garbled
/// half-translation (Czech speech on the English shortcut came out as
/// "I wanted to use the matici, but also the same."), so a confident mismatch
/// is transcribed as spoken and translated afterwards.
///
/// Conservative on purpose: short Czech clips are sometimes misdetected as
/// English (see Issue #5), so the detected language must be confident and the
/// requested one near-zero. Close pairs (cs/sk) are never switched — Whisper
/// confuses them and a forced hint there is what the user wants.
pub(crate) fn should_use_spoken_language(
    requested: &str,
    detected: &str,
    p_detected: f32,
    p_requested: f32,
) -> bool {
    const CLOSE_PAIRS: &[(&str, &str)] = &[("cs", "sk")];
    let close = CLOSE_PAIRS
        .iter()
        .any(|&(a, b)| (requested == a && detected == b) || (requested == b && detected == a));
    detected != requested && !close && p_detected >= 0.70 && p_requested <= 0.10
}

/// Whisper's prompt is cut to its last ~224 tokens, which would drop the
/// user's own words first — stay well under it.
const VOCABULARY_MAX_TERMS: usize = 40;
const VOCABULARY_MAX_CHARS: usize = 500;

/// Whisper's vocabulary hint: dictionary terms, then terms learned from the
/// speaker's history, then the selected glossaries (ranked, see
/// `processing::glossary`). Empty when there are none.
pub fn vocabulary_terms(settings: &Settings) -> Vec<String> {
    let mut candidates: Vec<String> = settings.dictionary.iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    if settings.learn_from_history {
        candidates.extend(crate::storage::speaker::load().terms);
    }
    if !settings.glossaries.is_empty() {
        let language = crate::processing::glossary::language_for(settings, &settings.source_language);
        candidates.extend(crate::processing::glossary::whisper_terms(settings, &language));
    }
    let mut terms: Vec<String> = Vec::new();
    let mut chars = 0;
    for t in candidates {
        if terms.len() >= VOCABULARY_MAX_TERMS {
            break;
        }
        if terms.iter().any(|x| x.eq_ignore_ascii_case(&t)) {
            continue;
        }
        let cost = t.chars().count() + 2;
        if chars + cost > VOCABULARY_MAX_CHARS {
            continue; // a shorter term further down may still fit
        }
        chars += cost;
        terms.push(t);
    }
    terms
}

/// crash.log: which glossaries this recording used and how many of their
/// terms made it into Whisper's prompt.
fn log_glossaries(settings: &Settings) {
    use crate::processing::glossary;
    if settings.glossaries.is_empty() {
        return;
    }
    let language = glossary::language_for(settings, &settings.source_language);
    let from_glossary = glossary::whisper_terms(settings, &language);
    let sent = vocabulary_terms(settings)
        .iter()
        .filter(|t| from_glossary.iter().any(|g| g.eq_ignore_ascii_case(t)))
        .count();
    if let Some(line) = glossary::log_summary(settings, &language, sent) {
        crate::log_to_file(&line);
    }
}

pub fn vocabulary_prompt(settings: &Settings) -> Option<String> {
    let terms = vocabulary_terms(settings);
    (!terms.is_empty()).then(|| format!("{}.", terms.join(", ")))
}

/// The transcript is nothing but (part of) the vocabulary prompt — what
/// Whisper produces on silence when it has a prompt. An echo usually repeats
/// the prompt's list (has a comma). A single prompt word counts only when the
/// audio was near-silent (`quiet`): otherwise it is real speech ("Merge.").
pub(crate) fn echoes_prompt(text: &str, prompt: &str, quiet: bool) -> bool {
    let norm = |s: &str| -> String {
        s.to_lowercase().chars().filter(|c| c.is_alphanumeric() || c.is_whitespace()).collect::<String>()
            .split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let (t, p) = (norm(text), norm(prompt));
    (quiet || text.contains(',')) && !t.is_empty() && p.contains(&t)
}

// ─── Hallucination filter (shared by cloud + local) ─────────────────────────
// Whisper (both local GGML and OpenAI's whisper-1) hallucinates these patterns
// on silence, noise, or quiet audio. They share the same training corpus, so
// they share the same failure modes — filter both paths identically.

const HALLUCINATION_EXACT: &[&str] = &[
    "[music]",
    "(music)",
    "[ music ]",
    "[silence]",
    "(silence)",
    "[ silence ]",
    "[noise]",
    "(noise)",
    "[ noise ]",
    "[applause]",
    "(applause)",
    "[laughing]",
    "(laughing)",
    "[singing]",
    "(singing)",
    "[background noise]",
    "(background noise)",
    "[blank_audio]",
    "(blank_audio)",
    "[speaking in foreign language]",
    "(speaking in foreign language)",
    "(foreign language)",
    "(speaking foreign language)",
    ".",
    "...",
    "thank you.",
    "thanks for watching!",
    "bye.",
];

const HALLUCINATION_SUBSTR: &[&str] = &[
    "titulky vytvořil",
    "překlad titulků",
    "subtitles by",
    "www.amara.org",
    "www.zeoranger.co.uk",
    "hradeckesluzby",
    "♪",
];

/// Detect whether a string is *only* a URL / domain (Whisper's bare-URL fallback).
/// Real speech contains spaces; URLs don't. Length-bounded to avoid stripping
/// legitimate sentences that happen to contain a dot.
fn looks_like_url_only(s: &str) -> bool {
    let trimmed = s.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed.contains(' ') {
        return false;
    }
    let len = trimmed.chars().count();
    if !(5..=80).contains(&len) {
        return false;
    }
    let lower = trimmed.to_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("www.") {
        return true;
    }
    // At least two alphanumeric dot-separated labels (e.g. example.com, sub.example.co.uk)
    let parts: Vec<&str> = trimmed.split('.').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 2 && parts.iter().all(|p| p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')) {
        return true;
    }
    false
}

pub fn filter_hallucinations(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let lower = trimmed.to_lowercase();

    // 1. Full-output exact match → drop entirely
    for pattern in HALLUCINATION_EXACT {
        if lower == *pattern {
            eprintln!("[TypeUrVoice] Hallucination filtered (exact): {:?}", text);
            return String::new();
        }
    }

    // 2. Subtitle-credit substrings → drop entirely when they dominate the output
    for pattern in HALLUCINATION_SUBSTR {
        if lower.contains(pattern) {
            eprintln!("[TypeUrVoice] Hallucination filtered (substring {:?}): {:?}", pattern, text);
            return String::new();
        }
    }

    // 3. Bare URL output → drop entirely
    if looks_like_url_only(trimmed) {
        eprintln!("[TypeUrVoice] Hallucination filtered (url-only): {:?}", text);
        return String::new();
    }

    // 4. Strip bracketed ASR tokens that appear inside otherwise-real speech
    let mut result = text.to_string();
    for pattern in HALLUCINATION_EXACT {
        // Skip bare-punctuation patterns ('.', '...') — substring-stripping them
        // would corrupt real sentences.
        if pattern.chars().all(|c| c == '.') {
            continue;
        }
        let upper = pattern.to_uppercase();
        let title: String = pattern
            .split_whitespace()
            .map(|w| {
                let mut c = w.chars();
                match c.next() {
                    Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        result = result.replace(pattern, "").replace(&upper, "").replace(&title, "");
    }

    result.trim().to_string()
}

#[cfg(feature = "local-whisper")]
type LocalCache = whisper_cache::WhisperCache;
#[cfg(not(feature = "local-whisper"))]
type LocalCache = ();

/// Run the local model on a blocking thread (CPU-intensive), wrapped in
/// catch_unwind because whisper.cpp (FFI) can panic, with a time limit so it
/// can't run forever. `check_language`: see `local::transcribe_segments_blocking`.
async fn run_local(
    cache: std::sync::Arc<LocalCache>,
    samples: &[f32],
    sample_rate: u32,
    settings: &Settings,
    check_language: bool,
    limit: std::time::Duration,
) -> Result<TranscriptionResult> {
    let model_key = settings.local_model.key().to_string();
    let language = settings.source_language.clone();
    let vocabulary = vocabulary_prompt(settings);
    let samples = samples.to_vec();
    let task = tokio::task::spawn_blocking(move || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            local::transcribe_segments_blocking(&cache, &samples, sample_rate, &model_key, &language, vocabulary.as_deref(), check_language)
                .map(|(result, _)| result)
        }))
    });
    match tokio::time::timeout(limit, task).await {
        Ok(Ok(Ok(inner))) => inner,
        Ok(Ok(Err(_panic))) => {
            eprintln!("[TypeUrVoice] Whisper transcription panicked!");
            Err(anyhow::anyhow!("Local transcription crashed. Try a different model or use Cloud engine."))
        }
        Ok(Err(e)) => {
            eprintln!("[TypeUrVoice] Whisper task join error: {}", e);
            Err(anyhow::anyhow!("Transcription task failed: {}", e))
        }
        Err(_) => {
            eprintln!("[TypeUrVoice] Whisper transcription timed out after {}s!", limit.as_secs());
            Err(anyhow::anyhow!("Transcription timed out. Try a shorter recording or a smaller model."))
        }
    }
}

/// Longer text in another alphabet was more likely really spoken than misheard.
const MISHEARD_MAX_CHARS: usize = 40;

/// The cloud API sometimes writes a short word in the wrong alphabet ("Děkuju."
/// came back in Ukrainian). Ask it again expecting only `hint` (`again`), then
/// try the local model (`on_device`). Neither future runs unless it's needed;
/// if nothing helps, the first transcript stands.
async fn fix_alphabet(
    first: (String, Vec<String>),
    hint: &str,
    known: &[&str],
    again: impl std::future::Future<Output = Result<(String, Vec<String>)>>,
    on_device: impl std::future::Future<Output = Result<String>>,
) -> (String, Vec<String>) {
    if !language::wrong_alphabet(&first.0, known) {
        return first;
    }
    let log = |msg: String| if !cfg!(test) { crate::log_to_file(&format!("Wrong alphabet: {msg}")) };
    let usable = |t: &str| !filter_hallucinations(t).is_empty() && !language::wrong_alphabet(t, known);
    log(format!("{} chars misheard, asking again for {hint} only", first.0.chars().count()));
    match again.await {
        Ok(second) if usable(&second.0) => {
            log("second try is fine".into());
            return second;
        }
        Ok(_) => log("second try didn't help".into()),
        Err(e) => log(format!("second try failed: {e}")),
    }
    if first.0.chars().count() <= MISHEARD_MAX_CHARS {
        match on_device.await {
            Ok(text) if usable(&text) => {
                log("used the local model".into());
                return (text, vec![hint.to_string()]);
            }
            Ok(_) => log("the local model didn't help".into()),
            Err(e) => log(format!("local model not used: {e}")),
        }
    }
    first
}

pub async fn transcribe(
    audio_wav: Vec<u8>,
    samples: &[f32],
    sample_rate: u32,
    settings: &Settings,
    api_key: Option<String>,
    http: &reqwest::Client,
    cache: std::sync::Arc<LocalCache>,
) -> Result<TranscriptionResult> {
    log_glossaries(settings);
    // Languages the cloud API says it heard; the local engine checks the audio itself.
    let mut reported: Vec<String> = Vec::new();
    let mut result = match settings.engine {
        Engine::Cloud => {
            let key = api_key.ok_or_else(|| {
                let vendor = match settings.cloud_transcription_provider {
                    crate::state::CloudTranscriptionProvider::OpenAi => "OpenAI",
                    crate::state::CloudTranscriptionProvider::Groq   => "Groq",
                };
                anyhow::anyhow!("No API key configured. Add your {} key in Settings → Engine.", vendor)
            })?;
            let ask = |settings: Settings, languages: Vec<String>, wav: Vec<u8>| {
                let key = &key;
                async move {
                    let languages: Vec<&str> = languages.iter().map(String::as_str).collect();
                    cloud::transcribe(
                        wav,
                        key,
                        &settings.source_language,
                        &languages,
                        &vocabulary_terms(&settings),
                        &settings.cloud_transcription_provider,
                        settings.cloud_transcription_model.as_deref(),
                        http,
                    ).await
                }
            };
            let known: Vec<&str> = user_languages(settings).into_iter().chain(requested_language(settings)).collect();
            let first = ask(settings.clone(), user_languages(settings).iter().map(|l| l.to_string()).collect(), audio_wav.clone()).await?;
            let (text, heard) = match requested_language(settings) {
                // "Detect": any language, so any alphabet, may be right.
                None => first,
                Some(requested) => {
                    let hint = language::likely_spoken(requested, &known);
                    let expecting = Settings { source_language: hint.to_string(), ..settings.clone() };
                    let again = async {
                        tokio::time::timeout(std::time::Duration::from_secs(15), ask(expecting.clone(), Vec::new(), audio_wav))
                            .await
                            .map_err(|_| anyhow::anyhow!("no answer within 15s"))?
                    };
                    let on_device = async {
                        if !local::is_model_downloaded(settings.local_model.key()) {
                            anyhow::bail!("not downloaded");
                        }
                        let result = run_local(cache.clone(), samples, sample_rate, &expecting, false, std::time::Duration::from_secs(30)).await;
                        // Rare with the Cloud engine: don't keep the model in memory for it.
                        #[cfg(feature = "local-whisper")]
                        cache.invalidate();
                        Ok(result?.text)
                    };
                    fix_alphabet(first, hint, &known, again, on_device).await
                }
            };
            reported = heard;
            Ok(TranscriptionResult {
                text,
                language: reported.first().cloned().unwrap_or_else(|| fallback_language(settings)),
                requested_language: None,
            })
        }
        Engine::Local => {
            run_local(cache, samples, sample_rate, settings, true, std::time::Duration::from_secs(120)).await
        }
    }?;

    // Log the raw Whisper response BEFORE filtering so we can tell the
    // difference between "Whisper returned nothing" and "filter wiped it".
    let preview = if settings.diagnostics_verbose {
        format!(", text={:?}", crate::logging::redact_preview(&result.text, 120))
    } else {
        String::new()
    };
    crate::log_to_file(&format!(
        "Whisper raw: lang={}, {} chars{}",
        result.language, result.text.len(), preview
    ));

    // Same Whisper model family in both paths ⇒ same training-data artifacts.
    // Filter cloud and local identically so hallucinated URLs / subtitle credits
    // don't leak through one engine.
    let before_filter_len = result.text.len();
    result.text = filter_hallucinations(&result.text);
    if result.text.len() != before_filter_len {
        crate::log_to_file(&format!(
            "Hallucination filter: {} → {} chars",
            before_filter_len, result.text.len()
        ));
    }

    if settings.remove_fillers {
        let before = result.text.len();
        result.text = crate::processing::fillers::remove_fillers(&result.text);
        if result.text.len() != before {
            crate::log_to_file(&format!("Filler filter: {} → {} chars", before, result.text.len()));
        }
    }
    settle_language(&mut result, &reported, settings);
    Ok(result)
}

/// The language the user asked for (shortcut or Settings); None for "auto".
fn requested_language(settings: &Settings) -> Option<&str> {
    Some(settings.source_language.as_str()).filter(|l| !l.is_empty() && *l != "auto")
}

/// The languages this user dictates in, going by their shortcuts.
fn user_languages(settings: &Settings) -> Vec<&str> {
    let mut languages = vec![settings.primary_language.as_str()];
    if settings.secondary_shortcut.is_some() {
        languages.push(&settings.secondary_language);
    }
    languages
}

/// Best guess when nothing told us the language.
fn fallback_language(settings: &Settings) -> String {
    requested_language(settings).unwrap_or(&settings.primary_language).to_string()
}

/// Work out what was really spoken. When that isn't the requested language,
/// `requested_language` is set and the pipeline translates into it.
fn settle_language(result: &mut TranscriptionResult, reported: &[String], settings: &Settings) {
    // Already settled from the audio (local engine), or nothing was said.
    if result.requested_language.is_some() || result.text.trim().is_empty() {
        return;
    }
    let requested = requested_language(settings);
    let mut known = user_languages(settings);
    known.extend(requested);
    let spoken = language::spoken(&result.text, reported, requested, &known);
    if settings.engine == Engine::Cloud && !cfg!(test) {
        crate::log_to_file(&format!(
            "Language check: requested={}, heard=[{}], spoken={}",
            requested.unwrap_or("auto"), reported.join(","), spoken.as_deref().unwrap_or("as requested")
        ));
    }
    match (requested, spoken) {
        (Some(req), Some(spoken)) if !language::same_or_close(&spoken, req) => {
            // Czech/Slovak are easily confused: prefer the one the user speaks.
            result.language = if language::same_or_close(&spoken, &settings.primary_language) {
                settings.primary_language.clone()
            } else {
                spoken
            };
            result.requested_language = Some(req.to_string());
        }
        (Some(req), _) => result.language = req.to_string(),
        (None, Some(spoken)) if settings.engine == Engine::Cloud => result.language = spoken,
        (None, _) => {}
    }
}

#[cfg(test)]
mod settle_language_tests {
    use super::*;

    fn settle(engine: Engine, source: &str, text: &str, reported: &[&str]) -> (String, Option<String>) {
        let settings = Settings { engine, source_language: source.into(), ..Settings::default() };
        let mut r = TranscriptionResult { text: text.into(), language: "en".into(), requested_language: None };
        let reported: Vec<String> = reported.iter().map(|s| s.to_string()).collect();
        settle_language(&mut r, &reported, &settings);
        (r.language, r.requested_language)
    }
    const CZECH: &str = "Včera jsme koupili čerstvý chléb a večer jsme uvařili polévku.";

    #[test]
    fn czech_on_english_shortcut_gets_translated() {
        let want = ("cs".to_string(), Some("en".to_string()));
        assert_eq!(settle(Engine::Cloud, "en", CZECH, &["cs"]), want);
        assert_eq!(settle(Engine::Cloud, "en", CZECH, &[]), want);
        assert_eq!(settle(Engine::Cloud, "en", CZECH, &["sk"]), want);
        assert_eq!(settle(Engine::Local, "en", CZECH, &[]), want);
    }

    #[test]
    fn matching_language_is_left_alone() {
        assert_eq!(settle(Engine::Cloud, "cs", CZECH, &["cs"]), ("cs".into(), None));
        assert_eq!(settle(Engine::Cloud, "sk", CZECH, &["cs"]), ("sk".into(), None));
    }

    #[test]
    fn automatic_never_assumes_english() {
        assert_eq!(settle(Engine::Cloud, "auto", CZECH, &[]), ("cs".into(), None));
    }

    /// Spoken-language check, cleanup and translation on real History entries,
    /// as if each had been dictated on the English shortcut with Cloud:
    /// `TYPEURVOICE_HISTORY_DB=… cargo test --lib shortcut_language_history -- --ignored --nocapture`
    /// With `TYPEURVOICE_LLM_URL=http://127.0.0.1:8090 TYPEURVOICE_IDS=1,2` those are also processed.
    #[test]
    #[ignore]
    fn shortcut_language_history() {
        let conn = rusqlite::Connection::open_with_flags(
            std::env::var("TYPEURVOICE_HISTORY_DB").expect("set TYPEURVOICE_HISTORY_DB"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        ).unwrap();
        let mut st = conn.prepare("SELECT id, raw_text, translated_text FROM transcriptions").unwrap();
        let rows: Vec<(i64, String, Option<String>)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap()
            .collect::<rusqlite::Result<_>>().unwrap();
        // Entries that were translated to English: the source must switch, the English must not.
        let (mut n, mut missed, mut false_switch) = (0, vec![], vec![]);
        for (id, raw, translated) in rows.iter().filter_map(|(i, r, t)| t.as_ref().map(|t| (i, r, t))) {
            n += 1;
            if settle(Engine::Cloud, "en", raw, &[]).1.is_none() { missed.push(*id); }
            if settle(Engine::Cloud, "en", translated, &[]).1.is_some() { false_switch.push(*id); }
            if settle(Engine::Cloud, "cs", raw, &[]).1.is_some() { false_switch.push(-*id); }
        }
        println!("{n} translated entries, text alone: not noticed {missed:?}, wrongly switched {false_switch:?}");
        // The same texts in short pieces, the hard case.
        for words in [3, 5, 8] {
            let count = |texts: Vec<&String>, want: bool| {
                let pieces: Vec<String> = texts.iter()
                    .flat_map(|t| t.split_whitespace().collect::<Vec<_>>().chunks_exact(words).map(|c| c.join(" ")).collect::<Vec<_>>())
                    .collect();
                let hits = pieces.iter().filter(|p| settle(Engine::Cloud, "en", p, &["en"]).1.is_some() == want).count();
                format!("{hits} of {}", pieces.len())
            };
            println!("{words}-word pieces: Czech not noticed {}, English mistaken {}",
                count(rows.iter().filter(|r| r.2.is_some()).map(|r| &r.1).collect(), false),
                count(rows.iter().filter_map(|r| r.2.as_ref()).collect(), true));
        }

        let Ok(url) = std::env::var("TYPEURVOICE_LLM_URL") else { return };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut texts: Vec<(String, String)> = std::env::var("TYPEURVOICE_IDS").unwrap_or_default()
            .split(',').filter(|id| !id.trim().is_empty())
            .map(|id| (id.to_string(), rows.iter().find(|r| r.0.to_string() == id.trim()).expect("no such id").1.clone()))
            .collect();
        // TYPEURVOICE_TEXTS='Ano.|Hotovo.': any other text.
        texts.extend(std::env::var("TYPEURVOICE_TEXTS").unwrap_or_default()
            .split('|').filter(|t| !t.is_empty()).map(|t| ("-".to_string(), t.to_string())));
        for (id, raw) in &texts {
            let (spoken, requested) = settle(Engine::Cloud, "en", raw, &["en"]);
            // What run_pipeline does with the result.
            let settings = Settings {
                text_processor: crate::state::TextProcessor::BuiltIn, text_processor_url: url.clone(),
                output_mode: crate::state::OutputMode::Clean, source_language: spoken.clone(),
                translation_enabled: requested.is_some(), target_language: requested.unwrap_or_default(),
                ..Settings::default()
            };
            let out = rt.block_on(crate::processing::process(
                raw, &spoken, &settings, None, &reqwest::Client::new(), &Default::default())).unwrap();
            println!("#{id} spoken {spoken}\n  said:   {raw}\n  pasted: {}", out.final_text);
        }
    }
}

#[cfg(test)]
mod fix_alphabet_tests {
    use super::*;
    use std::cell::Cell;

    /// (text, languages, asked again, used the local model)
    fn run(first: &str, second: Result<&str>, on_device: Result<&str>) -> (String, Vec<String>, bool, bool) {
        let (asked, local) = (Cell::new(false), Cell::new(false));
        let (text, heard) = tauri::async_runtime::block_on(fix_alphabet(
            (first.to_string(), vec!["en".into()]), "cs", &["cs", "en"],
            async { asked.set(true); second.map(|t| (t.to_string(), vec!["cs".into()])) },
            async { local.set(true); on_device.map(str::to_string) },
        ));
        (text, heard, asked.get(), local.get())
    }
    fn failed() -> Result<&'static str> { Err(anyhow::anyhow!("offline")) }

    #[test]
    fn normal_dictations_are_not_sent_twice() {
        assert_eq!(run("Dobrý den.", failed(), failed()), ("Dobrý den.".into(), vec!["en".into()], false, false));
    }

    #[test]
    fn second_try_replaces_the_misheard_word() {
        assert_eq!(run("Дякую.", Ok("Děkuju."), failed()), ("Děkuju.".into(), vec!["cs".into()], true, false));
    }

    #[test]
    fn local_model_when_the_second_try_does_not_help() {
        for second in [Ok("Дякую."), Ok(""), failed()] {
            assert_eq!(run("Дякую.", second, Ok("Děkuju.")), ("Děkuju.".into(), vec!["cs".into()], true, true));
        }
    }

    #[test]
    fn the_first_transcript_stands_when_nothing_helps() {
        for on_device in [failed(), Ok(""), Ok("Дякую."), Ok("[music]")] {
            assert_eq!(run("Дякую.", failed(), on_device).0, "Дякую.");
        }
        // Really spoken: the local model would only garble it.
        let long = "Завтра вранці ми поїдемо потягом до міста, а ввечері повернемося додому.";
        assert_eq!(run(long, Ok(long), Ok("Zavtra vranci")), (long.into(), vec!["en".into()], true, false));
    }
}

#[cfg(test)]
mod vocabulary_tests {
    #[test]
    fn echo_detection() {
        assert!(super::echoes_prompt("Acme API, Tauri.", "Acme API, Tauri, TypeUrVoice.", false));
        assert!(!super::echoes_prompt("Musíme používat Acme API.", "Acme API, Tauri.", false));
        assert!(!super::echoes_prompt("", "Acme", true));
        assert!(!super::echoes_prompt("Merge.", "Rebase, merge, commit.", false));
        assert!(super::echoes_prompt("Merge.", "Rebase, merge, commit.", true));
    }
}

#[cfg(test)]
mod language_switch_tests {
    use super::should_use_spoken_language as switch;

    #[test]
    fn czech_on_english_shortcut_switches() {
        assert!(switch("en", "cs", 0.93, 0.01));
    }

    #[test]
    fn matching_language_never_switches() {
        assert!(!switch("cs", "cs", 0.99, 0.99));
    }

    #[test]
    fn unsure_detection_keeps_the_hint() {
        // Short/quiet Czech clips misdetected as English (Issue #5).
        assert!(!switch("cs", "en", 0.55, 0.30));
        assert!(!switch("cs", "en", 0.80, 0.15));
    }

    #[test]
    fn close_pair_keeps_the_hint() {
        assert!(!switch("cs", "sk", 0.95, 0.02));
        assert!(!switch("sk", "cs", 0.95, 0.02));
    }
}
