//! Hosted list of extra Built-in models, so new GGUFs reach users without a
//! new build.
//!
//! Source: `catalog/llm-models.json` on GitHub `main` (`CATALOG_URL`). It is
//! fetched only while the user looks at the Built-in panel (at most once a
//! day, or on "Check for new models"), and cached in `llm-catalog.json` so the
//! list works offline and across restarts.
//!
//! The list is trusted only as far as it has to be. Every entry is checked
//! before use: the download must come from huggingface.co over HTTPS, the
//! file name must be a plain `*.gguf` name, the SHA-256 is pinned (and checked
//! after download and before every load, like the built-in ones), and an entry
//! can't reuse a built-in key or file name. Invalid entries are dropped one by
//! one, never the whole list.
//!
//! Publishing rule: never change the url/sha256 of a published key — add a new
//! key instead. (If you do, users who downloaded the old file are told to
//! delete and re-download it.)

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{LazyLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::models::{self, LlmModel};

pub const CATALOG_URL: &str =
    "https://raw.githubusercontent.com/nicolosicorp-prog/TypeUrVoice/main/catalog/llm-models.json";
const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_BYTES: usize = 256 * 1024;
const MAX_ENTRIES: usize = 40;

/// One entry as published (camelCase JSON).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    key: String,
    name: String,
    #[serde(default)]
    note: String,
    url: String,
    filename: String,
    sha256: String,
    size_mb: u32,
    ram_gb: f32,
    #[serde(default = "one")]
    min_runtime: u32,
}

fn one() -> u32 {
    1
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Published {
    #[serde(default)]
    models: Vec<serde_json::Value>,
}

/// On-disk cache: the accepted entries + when the list was last fetched.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cache {
    #[serde(default)]
    checked_at: u64,
    #[serde(default)]
    models: Vec<Entry>,
}

static CACHE: LazyLock<RwLock<Cache>> = LazyLock::new(|| RwLock::new(load_cache()));
static FETCH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Hosted models usable by this build.
pub fn hosted() -> Vec<LlmModel> {
    CACHE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .models
        .iter()
        .map(to_model)
        .collect()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// Unix seconds of the last successful check (0 = never).
    pub checked_at: u64,
    /// Hosted models now in the list.
    pub hosted: usize,
    /// Set when this check failed (the cached list is still used).
    pub error: Option<String>,
}

/// Fetch the hosted list if it's older than a day (or `force`), then report.
/// Network errors are returned in `Status::error`, never as `Err` — the
/// built-in models and the cached list keep working.
pub async fn refresh(http: &reqwest::Client, force: bool) -> Status {
    let _guard = FETCH_LOCK.lock().await;
    let checked_at = CACHE.read().unwrap_or_else(|e| e.into_inner()).checked_at;
    let fresh = now_secs().saturating_sub(checked_at) < MAX_AGE.as_secs();
    let mut error = None;
    if force || !fresh {
        match fetch(http).await {
            Ok(published) => {
                let previous = CACHE.read().unwrap_or_else(|e| e.into_inner()).models.clone();
                let models = merge(accept(published), previous, models::file_exists);
                let cache = Cache { checked_at: now_secs(), models };
                if let Err(e) = save_cache(&cache) {
                    log(&format!("Model catalog: could not save cache: {e}"));
                }
                log(&format!("Model catalog: {} hosted model(s)", cache.models.len()));
                *CACHE.write().unwrap_or_else(|e| e.into_inner()) = cache;
            }
            Err(e) => {
                log(&format!("Model catalog: check failed: {e}"));
                error = Some(e.to_string());
            }
        }
    }
    let cache = CACHE.read().unwrap_or_else(|e| e.into_inner());
    Status { checked_at: cache.checked_at, hosted: cache.models.len(), error }
}

async fn fetch(http: &reqwest::Client) -> Result<Published> {
    let url = catalog_url();
    let resp = http
        .get(&url)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| anyhow!("Couldn't reach the model list ({e})"))?;
    // Not published yet ⇒ no extra models, not an error.
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(Published::default());
    }
    if !resp.status().is_success() {
        return Err(anyhow!("The model list returned HTTP {}", resp.status()));
    }
    if resp.content_length().is_some_and(|n| n as usize > MAX_BYTES) {
        return Err(anyhow!("The model list is too large"));
    }
    let bytes = resp.bytes().await?;
    if bytes.len() > MAX_BYTES {
        return Err(anyhow!("The model list is too large"));
    }
    serde_json::from_slice(&bytes).map_err(|e| anyhow!("The model list isn't valid JSON ({e})"))
}

/// Debug builds can point at another list for testing.
fn catalog_url() -> String {
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("TYPEURVOICE_LLM_CATALOG_URL") {
        return url;
    }
    CATALOG_URL.to_string()
}

/// Keep the entries that pass `check`, in order, first wins on duplicates.
fn accept(published: Published) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for raw in published.models.into_iter().take(MAX_ENTRIES) {
        let entry: Entry = match serde_json::from_value(raw) {
            Ok(e) => e,
            Err(e) => {
                log(&format!("Model catalog: skipped an entry ({e})"));
                continue;
            }
        };
        if entry.min_runtime > models::LLM_RUNTIME {
            log(&format!(
                "Model catalog: {} needs a newer TypeUrVoice (runtime {} > {})",
                entry.key, entry.min_runtime, models::LLM_RUNTIME
            ));
            continue;
        }
        let clash = out.iter().any(|o| o.key == entry.key || o.filename == entry.filename);
        match check(&entry) {
            Ok(()) if !clash => out.push(entry),
            Ok(()) => log(&format!("Model catalog: skipped duplicate {}", entry.key)),
            Err(e) => log(&format!("Model catalog: skipped {}: {e}", entry.key)),
        }
    }
    out
}

/// Keep a previously listed model whose file is on disk even if the list
/// dropped it, so a model someone uses never vanishes from under them.
fn merge(mut new: Vec<Entry>, previous: Vec<Entry>, on_disk: impl Fn(&str) -> bool) -> Vec<Entry> {
    for old in previous {
        let listed = new.iter().any(|n| n.key == old.key || n.filename == old.filename);
        if !listed && on_disk(&old.filename) {
            new.push(old);
        }
    }
    new
}

fn check(e: &Entry) -> Result<()> {
    let key_ok = (1..=48).contains(&e.key.len())
        && e.key.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'));
    if !key_ok {
        return Err(anyhow!("bad key"));
    }
    if models::builtin_keys().any(|k| k == e.key) {
        return Err(anyhow!("key is built in"));
    }
    let file_ok = (6..=128).contains(&e.filename.len())
        && e.filename.ends_with(".gguf")
        && !e.filename.starts_with('.')
        && e.filename.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if !file_ok {
        return Err(anyhow!("bad filename"));
    }
    if models::builtin_filenames().any(|f| f.eq_ignore_ascii_case(&e.filename)) {
        return Err(anyhow!("filename is used by a built-in model"));
    }
    let url_ok = e.url.starts_with("https://huggingface.co/")
        && e.url.ends_with(&format!("/{}", e.filename))
        && !e.url.contains("..")
        && !e.url.contains(['?', '#', '@', '\\', ' ']);
    if !url_ok {
        return Err(anyhow!("download must be https://huggingface.co/…/<filename>"));
    }
    if e.sha256.len() != 64 || !e.sha256.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)) {
        return Err(anyhow!("sha256 must be 64 lowercase hex characters"));
    }
    if e.name.trim().is_empty() || e.name.chars().count() > 60 || e.note.chars().count() > 240 {
        return Err(anyhow!("name or note too long"));
    }
    if !(1..=40_000).contains(&e.size_mb) || !(e.ram_gb > 0.0 && e.ram_gb <= 128.0) {
        return Err(anyhow!("size out of range"));
    }
    Ok(())
}

/// crash.log, but not from unit tests (they'd write to the real log).
fn log(msg: &str) {
    #[cfg(not(test))]
    crate::log_to_file(msg);
    #[cfg(test)]
    let _ = msg;
}

fn to_model(e: &Entry) -> LlmModel {
    LlmModel {
        key: e.key.clone(),
        name: e.name.trim().to_string(),
        note: e.note.trim().to_string(),
        url: e.url.clone(),
        filename: e.filename.clone(),
        hash: e.sha256.clone(),
        size_mb: e.size_mb,
        ram_gb: e.ram_gb,
        hosted: true,
    }
}

fn cache_path() -> Result<PathBuf> {
    Ok(crate::storage::settings::typeurvoice_data_dir()?.join("llm-catalog.json"))
}

/// Re-checks every cached entry: a hand-edited cache gets no more trust than
/// the network list.
fn load_cache() -> Cache {
    let Some(text) = cache_path().ok().and_then(|p| std::fs::read_to_string(p).ok()) else {
        return Cache::default();
    };
    let Ok(mut cache) = serde_json::from_str::<Cache>(&text) else {
        return Cache::default();
    };
    cache.models.retain(|e| e.min_runtime <= models::LLM_RUNTIME && check(e).is_ok());
    cache
}

fn save_cache(cache: &Cache) -> Result<()> {
    let path = cache_path()?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(cache)?)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn entry(key: &str, file: &str) -> serde_json::Value {
        serde_json::json!({
            "key": key, "name": "Test", "note": "n",
            "url": format!("https://huggingface.co/org/repo/resolve/main/{file}"),
            "filename": file, "sha256": HASH, "sizeMb": 900, "ramGb": 1.2,
        })
    }

    fn keys(v: &[Entry]) -> Vec<&str> {
        v.iter().map(|e| e.key.as_str()).collect()
    }

    #[test]
    fn accepts_a_valid_entry() {
        let got = accept(Published { models: vec![entry("new-1b", "New-1B-Q4_K_M.gguf")] });
        assert_eq!(keys(&got), ["new-1b"]);
        assert!(to_model(&got[0]).hosted);
    }

    #[test]
    fn rejects_unsafe_entries() {
        let mut bad_host = entry("a", "A.gguf");
        bad_host["url"] = "https://evil.example/A.gguf".into();
        let mut http = entry("b", "B.gguf");
        http["url"] = "http://huggingface.co/org/repo/resolve/main/B.gguf".into();
        let traversal = entry("c", "../C.gguf");
        let mut wrong_file = entry("d", "D.gguf");
        wrong_file["url"] = "https://huggingface.co/org/repo/resolve/main/Other.gguf".into();
        let mut upper_hash = entry("e", "E.gguf");
        upper_hash["sha256"] = HASH.to_uppercase().into();
        let builtin_key = entry(models::DEFAULT_MODEL, "X.gguf");
        let builtin_file = entry("f", models::builtin_filenames().next().unwrap());
        let not_gguf = entry("g", "G.bin");
        let mut newer = entry("h", "H.gguf");
        newer["minRuntime"] = (models::LLM_RUNTIME + 1).into();
        let missing_field = serde_json::json!({ "key": "i" });
        let got = accept(Published {
            models: vec![
                bad_host, http, traversal, wrong_file, upper_hash, builtin_key,
                builtin_file, not_gguf, newer, missing_field, entry("ok", "Ok.gguf"),
            ],
        });
        assert_eq!(keys(&got), ["ok"]);
    }

    #[test]
    fn first_entry_wins_on_duplicates() {
        let got = accept(Published {
            models: vec![entry("x", "X.gguf"), entry("x", "Y.gguf"), entry("y", "X.gguf")],
        });
        assert_eq!(keys(&got), ["x"]);
    }

    #[test]
    fn keeps_dropped_models_that_are_downloaded() {
        let new = accept(Published { models: vec![entry("kept", "Kept.gguf")] });
        let previous = accept(Published {
            models: vec![entry("on-disk", "OnDisk.gguf"), entry("gone", "Gone.gguf"), entry("kept", "Kept.gguf")],
        });
        let merged = merge(new, previous, |f| f == "OnDisk.gguf");
        assert_eq!(keys(&merged), ["kept", "on-disk"]);
    }

    /// The file we publish must parse, and every entry in it must be accepted.
    #[test]
    fn published_file_is_valid() {
        let text = include_str!("../../../catalog/llm-models.json");
        let published: Published = serde_json::from_str(text).expect("valid JSON");
        let total = published.models.len();
        assert_eq!(accept(published).len(), total, "an entry in catalog/llm-models.json is rejected");
    }
}

/// Fetch a real list over HTTP (writes llm-catalog.json in the data folder).
/// `TYPEURVOICE_LLM_CATALOG_URL=http://127.0.0.1:8765/list.json cargo test --lib catalog_live -- --ignored --nocapture`
/// (unset ⇒ the GitHub URL).
#[cfg(test)]
#[tokio::test]
#[ignore]
async fn catalog_live() {
    let status = refresh(&reqwest::Client::new(), true).await;
    println!("{status:?}");
    for m in hosted() {
        println!("{} — {} ({} MB) {}", m.key, m.name, m.size_mb, m.url);
    }
    println!("all keys: {:?}", models::all().iter().map(|m| m.key.clone()).collect::<Vec<_>>());
}
