# Hosted model list

`llm-models.json` adds models to the **Built-in (on this Mac)** text processor
without shipping a new build. The app fetches it from GitHub `main`:

    https://raw.githubusercontent.com/nicolosicorp-prog/TypeUrVoice/main/catalog/llm-models.json

It is only fetched while the Built-in panel is open in Settings, at most once a
day (or when the user clicks **Check for new models**), and cached in
`~/Library/Application Support/TypeUrVoice/llm-catalog.json`. Code:
`src-tauri/src/local_llm/catalog.rs`.

## Entry format

```json
{
  "models": [
    {
      "key": "qwen3.5-1b",
      "name": "Qwen3.5 1B",
      "note": "One line shown under the name.",
      "url": "https://huggingface.co/<org>/<repo>/resolve/main/Qwen3.5-1B-Q4_K_M.gguf",
      "filename": "Qwen3.5-1B-Q4_K_M.gguf",
      "sha256": "<64 lowercase hex>",
      "sizeMb": 900,
      "ramGb": 1.2,
      "minRuntime": 1
    }
  ]
}
```

The app drops any entry that breaks a rule (the rest still load):

- `key`: lowercase letters, digits, `.`, `-`, `_`; at most 48 characters; not a built-in key.
- `filename`: a plain `*.gguf` name (letters, digits, `.`, `-`, `_`), not used by a built-in model.
- `url`: `https://huggingface.co/…/<filename>`, with no query string.
- `sha256`: the file's SHA-256 in lowercase hex. Get it with `shasum -a 256 <file>`
  after downloading, or from the file's LFS "oid" on Hugging Face.
- `name` ≤ 60 characters, `note` ≤ 240, `sizeMb` 1–40000, `ramGb` 0–128.
- `minRuntime`: the lowest `LLM_RUNTIME` (in `local_llm/models.rs`) that can run
  the model. It goes up by one each time the bundled llama-server (llama.cpp)
  is upgraded. Use a higher value for a model architecture that the current
  llama-server can't load; older builds then hide the entry.
- At most 40 entries; on a duplicate key or file name the first entry wins.

## Rules for publishing

- **Never change the `url` or `sha256` of a published key.** Publish a new key
  instead. Users who already downloaded the old file would otherwise get
  "Model verification failed" and have to download it again.
- Removing an entry hides it only for users who haven't downloaded it.
- Before publishing, run `cargo test --lib local_llm` — the
  `published_file_is_valid` test fails if any entry would be dropped.
- Try the model with the bundled llama-server first, e.g. with the
  `translate_history` / `markdown_history` replay tests from CLAUDE.md.
- The repo is public: the file goes live as soon as it's on `main`.
