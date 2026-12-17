//! Catalog of downloadable GGUF models for the Built-in text processor.
//!
//! Two sources, merged:
//! - `BUILTIN` — compiled in. Hashes are the Hugging Face LFS SHA-256 values
//!   (verified against a local `shasum -a 256` of the downloaded file;
//!   gemma-4-e4b and qwen3.5-9b rely on the published HF oid, still verified
//!   on download). All models are Apache-2.0.
//! - the hosted list (`catalog.rs`) — extra models published on GitHub after a
//!   build shipped. Built-in keys always win, so a hosted entry can add models
//!   but never change one that's compiled in.

use anyhow::Result;
use serde::Serialize;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq)]
pub struct LlmModel {
    pub key: String,
    pub name: String,
    pub note: String,
    pub url: String,
    pub filename: String,
    /// Lowercase hex SHA-256 of the GGUF.
    pub hash: String,
    pub size_mb: u32,
    /// Approximate resident memory while loaded (weights + 4k context).
    pub ram_gb: f32,
    /// Came from the hosted list rather than this build.
    pub hosted: bool,
}

/// Compiled-in entry (static strings so the table stays a `const`).
struct Builtin {
    key: &'static str,
    name: &'static str,
    note: &'static str,
    url: &'static str,
    filename: &'static str,
    hash: &'static str,
    size_mb: u32,
    ram_gb: f32,
}

impl Builtin {
    fn to_model(&self) -> LlmModel {
        LlmModel {
            key: self.key.into(),
            name: self.name.into(),
            note: self.note.into(),
            url: self.url.into(),
            filename: self.filename.into(),
            hash: self.hash.into(),
            size_mb: self.size_mb,
            ram_gb: self.ram_gb,
            hosted: false,
        }
    }
}

pub const DEFAULT_MODEL: &str = "qwen3.5-2b";

/// What the bundled llama-server can run. A hosted entry with a higher
/// `minRuntime` is hidden (its architecture may be newer than our llama.cpp).
/// Bump together with `LLAMA_TAG` in scripts/build-llama-server.sh — the
/// `runtime_matches_llama_tag` test fails until both change.
pub const LLM_RUNTIME: u32 = 1;
const RUNTIME_LLAMA_TAG: &str = "v0.6.0";

const BUILTIN: &[Builtin] = &[
    Builtin {
        key: "qwen3.5-0.8b",
        name: "Qwen3.5 0.8B",
        note: "Tiniest and fastest. Fine for punctuation fixes; weaker rewriting.",
        url: "https://huggingface.co/ggml-org/Qwen3.5-0.8B-GGUF/resolve/main/Qwen3.5-0.8B-Q8_0.gguf",
        filename: "Qwen3.5-0.8B-Q8_0.gguf",
        hash: "37ae482d336108d23516fa35e8e0c4126688d81018b87178a18d752a1357814f",
        size_mb: 830,
        ram_gb: 1.1,
    },
    Builtin {
        key: "qwen3.5-2b",
        name: "Qwen3.5 2B",
        note: "Recommended. Fast cleanup in 100+ languages, including Czech and Slovak.",
        url: "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/main/Qwen3.5-2B-Q4_K_M.gguf",
        filename: "Qwen3.5-2B-Q4_K_M.gguf",
        hash: "aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223",
        size_mb: 1280,
        ram_gb: 1.6,
    },
    Builtin {
        key: "qwen3.5-4b",
        name: "Qwen3.5 4B",
        note: "Best quality of the small models — better for Polished and Custom prompts.",
        url: "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-Q4_K_M.gguf",
        filename: "Qwen3.5-4B-Q4_K_M.gguf",
        hash: "00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4",
        size_mb: 2740,
        ram_gb: 3.2,
    },
    Builtin {
        key: "gemma-4-e2b",
        name: "Gemma 4 E2B",
        note: "Google's small multilingual model (140+ languages). Strong on Central European text.",
        url: "https://huggingface.co/unsloth/gemma-4-E2B-it-GGUF/resolve/main/gemma-4-E2B-it-Q4_K_M.gguf",
        filename: "gemma-4-E2B-it-Q4_K_M.gguf",
        hash: "740185b21d22ceb83a11c3aa62ad5842ef32c70f6096d756bbee85a1e4ec34b8",
        size_mb: 3110,
        ram_gb: 3.6,
    },
    Builtin {
        key: "gemma-4-e4b",
        name: "Gemma 4 E4B",
        note: "Larger Gemma 4 — noticeably better Polished, Custom and translation (e.g. Czech → English). Best on 16 GB Macs.",
        url: "https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/main/gemma-4-E4B-it-Q4_K_M.gguf",
        filename: "gemma-4-E4B-it-Q4_K_M.gguf",
        hash: "85a896a047553e842f25297ee5b031d64ff30147d9c4af17b1e4b394cd1fab87",
        size_mb: 4980,
        ram_gb: 5.5,
    },
    Builtin {
        key: "qwen3.5-9b",
        name: "Qwen3.5 9B",
        note: "Highest quality on-device option, best for translation. Slower; needs a 16 GB Mac or more.",
        url: "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/Qwen3.5-9B-Q4_K_M.gguf",
        filename: "Qwen3.5-9B-Q4_K_M.gguf",
        hash: "03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8",
        size_mb: 5680,
        ram_gb: 6.3,
    },
];

pub(crate) fn builtin_keys() -> impl Iterator<Item = &'static str> {
    BUILTIN.iter().map(|b| b.key)
}

pub(crate) fn builtin_filenames() -> impl Iterator<Item = &'static str> {
    BUILTIN.iter().map(|b| b.filename)
}

/// Built-in models first, then hosted ones (in the hosted list's order).
pub fn all() -> Vec<LlmModel> {
    let mut v: Vec<LlmModel> = BUILTIN.iter().map(Builtin::to_model).collect();
    v.extend(super::catalog::hosted());
    v
}

pub fn lookup(key: &str) -> Option<LlmModel> {
    if let Some(b) = BUILTIN.iter().find(|m| m.key == key) {
        return Some(b.to_model());
    }
    super::catalog::hosted().into_iter().find(|m| m.key == key)
}

pub fn models_dir() -> Result<PathBuf> {
    let dir = crate::storage::settings::typeurvoice_data_dir()?.join("llm-models");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn path(key: &str) -> Result<PathBuf> {
    let info = lookup(key).ok_or_else(|| anyhow::anyhow!("Unknown built-in model: {}", key))?;
    Ok(models_dir()?.join(info.filename))
}

pub fn is_downloaded(key: &str) -> bool {
    path(key).map(|p| p.exists()).unwrap_or(false)
}

pub(crate) fn file_exists(filename: &str) -> bool {
    models_dir().map(|d| d.join(filename).exists()).unwrap_or(false)
}

/// Row for the Settings UI.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRow {
    pub key: String,
    pub name: String,
    pub note: String,
    pub size_mb: u32,
    pub ram_gb: f32,
    pub downloaded: bool,
    pub recommended: bool,
    pub hosted: bool,
}

pub fn rows() -> Vec<ModelRow> {
    let dir = models_dir().ok();
    all()
        .into_iter()
        .map(|m| ModelRow {
            downloaded: dir.as_ref().is_some_and(|d| d.join(&m.filename).exists()),
            recommended: m.key == DEFAULT_MODEL,
            key: m.key,
            name: m.name,
            note: m.note,
            size_mb: m.size_mb,
            ram_gb: m.ram_gb,
            hosted: m.hosted,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_is_well_formed() {
        assert!(BUILTIN.iter().any(|m| m.key == DEFAULT_MODEL));
        for m in BUILTIN {
            assert_eq!(m.hash.len(), 64, "{}", m.key);
            assert!(m.hash.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
            assert!(m.url.ends_with(m.filename), "{}", m.key);
            assert_eq!(BUILTIN.iter().filter(|o| o.key == m.key).count(), 1);
        }
    }

    #[test]
    fn runtime_matches_llama_tag() {
        let script = include_str!("../../../scripts/build-llama-server.sh");
        let tag = script
            .lines()
            .find_map(|l| l.strip_prefix("LLAMA_TAG=\""))
            .and_then(|l| l.split('"').next())
            .expect("LLAMA_TAG in build-llama-server.sh");
        assert_eq!(
            tag, RUNTIME_LLAMA_TAG,
            "llama-server version changed: bump LLM_RUNTIME and RUNTIME_LLAMA_TAG in models.rs"
        );
    }
}
