use anyhow::{Context, Result};
use reqwest::multipart;
use serde::Deserialize;
use crate::storage::dictionary;
use crate::state::CloudTranscriptionProvider;

#[derive(Deserialize)]
struct TranscriptionResponse {
    text: String,
    /// What was actually spoken. Only `gpt-transcribe` sends this; empty when
    /// it couldn't tell. The Whisper models don't report a language in `json`.
    #[serde(default)]
    languages: Vec<DetectedLanguage>,
}

#[derive(Deserialize)]
struct DetectedLanguage {
    code: String,
}

/// Form fields that tell the model which languages to expect. `gpt-transcribe`
/// takes every language the user may be speaking and rejects the single
/// `language` field the other models use.
fn language_fields(model: &str, source_language: &str, user_languages: &[&str]) -> Vec<(&'static str, String)> {
    if source_language == "auto" || source_language.is_empty() {
        return Vec::new();
    }
    if model != "gpt-transcribe" {
        return vec![("language", source_language.to_string())];
    }
    let mut codes = vec![source_language];
    for &l in user_languages {
        if !l.is_empty() && l != "auto" && !codes.contains(&l) {
            codes.push(l);
        }
    }
    codes.into_iter().map(|c| ("languages[]", c.to_string())).collect()
}

/// Per-provider transcription endpoint + default model id. Both speak the
/// same multipart /audio/transcriptions OpenAI shape, so we just swap URL +
/// model + key.
///
/// Defaults (Oct 2026): OpenAI `gpt-transcribe` replaced whisper-1 as the
/// recommended file-transcription model (lower error rate, cheaper per
/// minute); Groq `whisper-large-v3-turbo` is the fast multilingual option.
fn whisper_endpoint(provider: &CloudTranscriptionProvider) -> (&'static str, &'static str, &'static str) {
    match provider {
        CloudTranscriptionProvider::OpenAi => (
            "https://api.openai.com/v1/audio/transcriptions",
            "gpt-transcribe",
            "OpenAI",
        ),
        CloudTranscriptionProvider::Groq => (
            "https://api.groq.com/openai/v1/audio/transcriptions",
            "whisper-large-v3-turbo",
            "Groq",
        ),
    }
}

/// Selectable transcription models per provider, default first.
pub fn transcription_models(provider: &CloudTranscriptionProvider) -> &'static [&'static str] {
    match provider {
        CloudTranscriptionProvider::OpenAi => &["gpt-transcribe", "gpt-4o-mini-transcribe", "whisper-1"],
        CloudTranscriptionProvider::Groq   => &["whisper-large-v3-turbo", "whisper-large-v3"],
    }
}

/// Which key slot to read from `keys.json` for cloud Whisper transcription.
pub fn key_slot_for(provider: &CloudTranscriptionProvider) -> &'static str {
    match provider {
        CloudTranscriptionProvider::OpenAi => "openai",
        CloudTranscriptionProvider::Groq   => "compat:groq",
    }
}

/// Returns the text and the languages the API heard (empty if it didn't say).
pub async fn transcribe(
    audio_wav: Vec<u8>,
    api_key: &str,
    source_language: &str,
    user_languages: &[&str],
    dict_words: &[String],
    provider: &CloudTranscriptionProvider,
    model_override: Option<&str>,
    http: &reqwest::Client,
) -> anyhow::Result<(String, Vec<String>)> {
    let (url, default_model, vendor) = whisper_endpoint(provider);
    // Only honour an override that belongs to this provider — a stale value
    // left over from switching OpenAI ↔ Groq would otherwise 400.
    let model = model_override
        .filter(|m| transcription_models(provider).contains(m))
        .unwrap_or(default_model);

    let file_part = multipart::Part::bytes(audio_wav)
        .file_name("audio.wav")
        .mime_str("audio/wav")?;

    let mut form = multipart::Form::new()
        .part("file", file_part)
        .text("model", model.to_string())
        .text("response_format", "json");

    for (name, code) in language_fields(model, source_language, user_languages) {
        form = form.text(name, code);
    }

    if let Some(prompt) = dictionary::format_for_whisper(dict_words) {
        form = form.text("prompt", prompt);
    }

    let response = http
        .post(url)
        .bearer_auth(api_key)
        .multipart(form)
        .timeout(std::time::Duration::from_secs(60))  // per-call budget
        .send()
        .await
        .with_context(|| format!("Failed to reach {} Whisper API", vendor))?;

    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(anyhow::anyhow!(
            "{} API error {}: {}",
            vendor,
            status.as_u16(),
            body
        ));
    }

    let result: TranscriptionResponse = response.json().await.context("Failed to parse Whisper response")?;

    Ok((
        result.text.trim().to_string(),
        result.languages.into_iter().map(|l| l.code.to_lowercase()).collect(),
    ))
}

/// Probe the lightest available endpoint for the given key slot. Returns true
/// on HTTP 2xx, false otherwise. `slot` matches `keys.json` slot names.
///
/// Per-provider probes:
///   - openai / compat:* → GET /models with Bearer key (OpenAI standard)
///   - anthropic         → tiny POST /v1/messages (Anthropic has no GET /models we can rely on)
///   - gemini            → GET /v1beta/models with Bearer key
pub async fn test_provider_key(slot: &str, api_key: &str, http: &reqwest::Client) -> Result<bool> {
    use std::time::Duration;
    const TIMEOUT: Duration = Duration::from_secs(10);

    if slot == "anthropic" {
        // Smallest possible probe — 1 token of output.
        let body = serde_json::json!({
            "model": "claude-haiku-5-5",
            "max_tokens": 1,
            "messages": [{"role": "user", "content": "hi"}]
        });
        let response = http.post("https://api.anthropic.com/v1/messages")
            .header("anthropic-version", "2023-06-01")
            .header("x-api-key", api_key)
            .timeout(TIMEOUT)
            .json(&body)
            .send().await?;
        // 401/403 ⇒ bad key. 200 / 400 (validation) / 429 (rate limit) ⇒ key is valid.
        return Ok(response.status().is_success() || response.status().as_u16() == 429);
    }

    if slot == "gemini" {
        let response = http.get("https://generativelanguage.googleapis.com/v1beta/models")
            .header(crate::processing::providers::gemini::API_KEY_HEADER, api_key)
            .timeout(TIMEOUT)
            .send().await?;
        return Ok(response.status().is_success());
    }

    // OpenAI + every OpenAI-compatible provider.
    let url = match slot {
        "openai"            => "https://api.openai.com/v1/models",
        "compat:grok"       => "https://api.x.ai/v1/models",
        "compat:groq"       => "https://api.groq.com/openai/v1/models",
        "compat:deepseek"   => "https://api.deepseek.com/v1/models",
        "compat:mistral"    => "https://api.mistral.ai/v1/models",
        "compat:openrouter" => "https://openrouter.ai/api/v1/models",
        "compat:perplexity" => "https://api.perplexity.ai/models",
        "compat:together"   => "https://api.together.xyz/v1/models",
        // Custom endpoint can't be probed without knowing the URL — caller
        // should test by attempting an actual completion.
        _ => return Ok(false),
    };

    let response = http.get(url)
        .bearer_auth(api_key)
        .timeout(TIMEOUT)
        .send().await?;
    Ok(response.status().is_success())
}

#[cfg(test)]
mod tests {
    use super::{language_fields, TranscriptionResponse};

    #[test]
    fn reads_the_languages_that_were_heard() {
        let r: TranscriptionResponse = serde_json::from_str(
            r#"{"text":"Dobrý den","languages":[{"code":"cs"}],"usage":{"type":"tokens"}}"#,
        ).unwrap();
        assert_eq!(r.languages[0].code, "cs");
        // Whisper models: no such field.
        let r: TranscriptionResponse = serde_json::from_str(r#"{"text":"Hi"}"#).unwrap();
        assert!(r.languages.is_empty());
    }

    #[test]
    fn language_hint_matches_the_model() {
        let codes = |m, s| language_fields(m, s, &["cs", "en"]);
        assert_eq!(codes("gpt-transcribe", "en"),
            [("languages[]", "en".to_string()), ("languages[]", "cs".to_string())]);
        assert_eq!(codes("whisper-large-v3-turbo", "en"), [("language", "en".to_string())]);
        assert!(codes("gpt-transcribe", "auto").is_empty());
        // The second try after a wrong alphabet expects one language only.
        assert_eq!(language_fields("gpt-transcribe", "cs", &[]), [("languages[]", "cs".to_string())]);
    }
}
