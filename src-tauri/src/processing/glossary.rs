//! Glossaries: the field vocabularies the user picks at onboarding or in
//! Settings → Dictionary ("Software", "Medicine", …).
//!
//! A glossary is a bundled `DictPack` per (language, field). Unlike an
//! occupation profile it never changes how text is rewritten — it only helps
//! terms come out spelled right:
//! - Whisper gets a short, ranked slice (`whisper_terms`) — its prompt is
//!   small, so the terms it is most likely to miss go first.
//! - The cleanup step gets the terms that look like words in the transcript
//!   (`relevant_terms`), so the prompt stays short even with 3 glossaries.
//!
//! Terms the user removed (`Settings::glossary_removed`) are never used.

use super::guard::{fold, similarity};
use super::profile_dictionaries::{self, DictPack};
use crate::state::Settings;

/// Field ids, in the order the UI shows them. Must match the `occupation`
/// value of the bundled packs.
pub const FIELDS: &[&str] = &["medicine", "law", "accounting", "marketing", "software", "office"];

/// Most glossaries a user can pick (keeps the Whisper slice meaningful).
pub const MAX_SELECTED: usize = 3;

/// Glossary terms for the cleanup prompt are capped at this many.
const MAX_RELEVANT: usize = 30;

/// The pack language for a recording language. "auto" (or empty) falls back
/// to the primary shortcut's language, then English.
pub fn language_for(settings: &Settings, recording_language: &str) -> String {
    let pick = |l: &str| {
        let l = l.trim().to_lowercase();
        (!l.is_empty() && l != "auto").then(|| l.chars().take(2).collect::<String>())
    };
    pick(recording_language)
        .or_else(|| pick(&settings.primary_language))
        .unwrap_or_else(|| "en".to_string())
}

fn removed_set(settings: &Settings) -> std::collections::HashSet<String> {
    settings.glossary_removed.iter().map(|t| t.trim().to_lowercase()).collect()
}

/// The packs selected for this language, in selection order. Unknown field
/// ids and languages we don't ship are skipped.
fn selected_packs(settings: &Settings, language: &str) -> Vec<&'static DictPack> {
    let mut out: Vec<&'static DictPack> = Vec::new();
    for field in &settings.glossaries {
        if let Some(p) = profile_dictionaries::pack(language, field) {
            if !out.iter().any(|q| std::ptr::eq(*q, p)) {
                out.push(p);
            }
        }
    }
    out
}

/// Usable terms of one pack (removed ones dropped), in pack order.
fn pack_terms(pack: &DictPack, removed: &std::collections::HashSet<String>) -> Vec<String> {
    pack.entries
        .iter()
        .map(|e| e.term.trim().to_string())
        .filter(|t| !t.is_empty() && !removed.contains(&t.to_lowercase()))
        .collect()
}

/// How likely Whisper is to get a term wrong without help. Brand/acronym
/// casing (ESLint, KPI) is the worst; in a non-English pack, ASCII-only terms
/// are loanwords or Latin ("pull request", "status praesens") that Whisper
/// tends to force into native spelling.
fn whisper_priority(term: &str, language: &str) -> u8 {
    let letters: Vec<char> = term.chars().filter(|c| c.is_alphabetic()).collect();
    let odd_case = letters.iter().skip(1).any(|c| c.is_uppercase())
        || (letters.len() >= 2 && letters.iter().all(|c| c.is_uppercase()));
    if odd_case {
        3
    } else if language != "en" && term.is_ascii() {
        2
    } else {
        1
    }
}

/// All selected glossary terms for this language, ranked for Whisper and
/// interleaved across glossaries so each field gets a share of the prompt.
pub fn whisper_terms(settings: &Settings, language: &str) -> Vec<String> {
    let removed = removed_set(settings);
    let mut lists: Vec<std::collections::VecDeque<String>> = selected_packs(settings, language)
        .into_iter()
        .map(|p| {
            let mut terms = pack_terms(p, &removed);
            // Stable: equal priority keeps pack order.
            terms.sort_by_key(|t| std::cmp::Reverse(whisper_priority(t, language)));
            terms.into()
        })
        .collect();
    let mut out = Vec::new();
    while lists.iter().any(|l| !l.is_empty()) {
        for l in lists.iter_mut() {
            if let Some(t) = l.pop_front() {
                if !out.iter().any(|x: &String| x.eq_ignore_ascii_case(&t)) {
                    out.push(t);
                }
            }
        }
    }
    out
}

/// Glossary terms that look like words in `text` — what the cleanup step
/// needs to spell them right, without sending whole glossaries.
pub fn relevant_terms(settings: &Settings, language: &str, text: &str) -> Vec<String> {
    let removed = removed_set(settings);
    let words: Vec<String> = text.split_whitespace().map(fold).filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    for pack in selected_packs(settings, language) {
        for term in pack_terms(pack, &removed) {
            if out.len() >= MAX_RELEVANT {
                return out;
            }
            if out.iter().any(|x| x.eq_ignore_ascii_case(&term)) {
                continue;
            }
            if term_matches(&term, &words) {
                out.push(term);
            }
        }
    }
    out
}

/// A term matches when one of its words appears in the text — exactly for
/// short words (PR, KPI), or nearly (inflection, mishearing) for longer ones.
fn term_matches(term: &str, words: &[String]) -> bool {
    term.split_whitespace().map(fold).filter(|t| !t.is_empty()).any(|t| {
        if t.chars().count() < 4 {
            words.iter().any(|w| *w == t)
        } else {
            words.iter().any(|w| similarity(w, &t) >= 0.75)
        }
    })
}

/// One crash.log line: which glossaries were active for a recording.
/// `None` when no glossary is selected.
pub fn log_summary(settings: &Settings, language: &str, sent_to_whisper: usize) -> Option<String> {
    if settings.glossaries.is_empty() {
        return None;
    }
    let removed = removed_set(settings);
    let packs = selected_packs(settings, language);
    if packs.is_empty() {
        return Some(format!(
            "Glossaries: {} selected, but none exist for language {language}",
            settings.glossaries.join(", ")
        ));
    }
    let parts: Vec<String> = packs
        .iter()
        .map(|p| format!("{} ({language}, {} terms)", p.occupation, pack_terms(p, &removed).len()))
        .collect();
    Some(format!("Glossaries: {}, {sent_to_whisper} sent to Whisper", parts.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings_with(fields: &[&str]) -> Settings {
        Settings { glossaries: fields.iter().map(|s| s.to_string()).collect(), ..Settings::default() }
    }

    #[test]
    fn language_falls_back_to_primary_then_english() {
        let mut s = Settings::default();
        s.primary_language = "sk".into();
        assert_eq!(language_for(&s, "cs"), "cs");
        assert_eq!(language_for(&s, "auto"), "sk");
        s.primary_language = "auto".into();
        assert_eq!(language_for(&s, ""), "en");
    }

    #[test]
    fn nothing_selected_means_no_terms() {
        let s = Settings::default();
        assert!(whisper_terms(&s, "cs").is_empty());
        assert!(relevant_terms(&s, "cs", "udělal jsem pull request").is_empty());
        assert!(log_summary(&s, "cs", 0).is_none());
    }

    #[test]
    fn whisper_terms_put_odd_casing_and_loanwords_first() {
        let s = settings_with(&["software"]);
        let terms = whisper_terms(&s, "cs");
        assert!(!terms.is_empty());
        assert_eq!(whisper_priority(&terms[0], "cs"), 3, "first term {:?}", terms[0]);
        assert_eq!(whisper_priority("ESLint", "en"), 3);
        assert_eq!(whisper_priority("KPI", "cs"), 3);
        assert_eq!(whisper_priority("pull request", "cs"), 2);
        assert_eq!(whisper_priority("pull request", "en"), 1);
        assert_eq!(whisper_priority("vyšetření", "cs"), 1);
    }

    #[test]
    fn whisper_terms_interleave_fields() {
        let s = settings_with(&["software", "medicine"]);
        let terms = whisper_terms(&s, "cs");
        let soft = profile_dictionaries::pack("cs", "software").unwrap();
        let in_soft = |t: &String| soft.entries.iter().any(|e| e.term.eq_ignore_ascii_case(t));
        assert!(terms[..6].iter().any(|t| !in_soft(t)), "medicine missing from the top: {:?}", &terms[..6]);
    }

    #[test]
    fn removed_terms_are_never_used() {
        let mut s = settings_with(&["software"]);
        let first = whisper_terms(&s, "cs")[0].clone();
        s.glossary_removed = vec![first.to_uppercase()];
        assert!(!whisper_terms(&s, "cs").iter().any(|t| t.eq_ignore_ascii_case(&first)));
    }

    #[test]
    fn relevant_terms_follow_the_transcript() {
        let s = settings_with(&["software"]);
        let found = relevant_terms(&s, "en", "Please open a pull request and run the linter.");
        assert!(found.iter().any(|t| t.eq_ignore_ascii_case("pull request")), "{found:?}");
        assert!(relevant_terms(&s, "en", "See you tomorrow at lunch.").len() <= 2);
    }

    #[test]
    fn short_terms_need_an_exact_word() {
        assert!(term_matches("PR", &["pr".to_string()]));
        assert!(!term_matches("PR", &["pro".to_string()]));
        assert!(term_matches("diagnóza", &[fold("diagnózu")]));
    }

    #[test]
    fn unknown_language_is_logged() {
        let s = settings_with(&["software"]);
        assert!(whisper_terms(&s, "de").is_empty());
        assert!(log_summary(&s, "de", 0).unwrap().contains("none exist"));
    }
}
