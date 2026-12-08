//! Learned speaker profile — what TypeUrVoice has picked up about how the
//! user speaks: topics, names/terms, words the recognizer keeps mishearing,
//! and phrasing style. Written by `processing::learn` from history, read by
//! cleanup, translation and Whisper's vocabulary hint.
//!
//! Kept in its own file, not in settings.json: the Settings UI writes the
//! whole settings object back on every change, which would overwrite a
//! profile updated in the background.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SpeakerProfile {
    pub topics: String,
    pub terms: Vec<String>,
    /// "heard → meant" pairs and the pronunciation pattern behind them.
    pub recognition: String,
    pub style: String,
    /// Unix seconds of the last update (0 = never).
    pub updated_at: i64,
    /// Highest history id the profile has seen — new dictations after it
    /// count towards the next update.
    pub last_history_id: i64,
    /// Terms the user typed in Settings — kept (first) on every update.
    pub user_terms: Vec<String>,
    /// Terms the user deleted — learning never adds them back.
    pub removed_terms: Vec<String>,
    /// Text fields the user wrote by hand ("topics", "recognition",
    /// "style") — learning leaves them alone.
    pub user_fields: Vec<String>,
}

/// Most terms a profile holds; the user's own terms are never cut.
const MAX_TERMS: usize = 30;

const TEXT_FIELDS: [&str; 3] = ["topics", "recognition", "style"];

fn contains(list: &[String], term: &str) -> bool {
    list.iter().any(|t| t.trim().eq_ignore_ascii_case(term.trim()))
}

fn remove(list: &mut Vec<String>, term: &str) {
    list.retain(|t| !t.trim().eq_ignore_ascii_case(term.trim()));
}

fn push_unique(list: &mut Vec<String>, term: &str) {
    if !contains(list, term) {
        list.push(term.trim().to_string());
    }
}

fn field<'a>(p: &'a SpeakerProfile, name: &str) -> &'a str {
    match name {
        "topics" => &p.topics,
        "recognition" => &p.recognition,
        _ => &p.style,
    }
}

fn field_mut<'a>(p: &'a mut SpeakerProfile, name: &str) -> &'a mut String {
    match name {
        "topics" => &mut p.topics,
        "recognition" => &mut p.recognition,
        _ => &mut p.style,
    }
}

/// The user saved `edited` over `on_disk` in Settings: remember what they
/// added, deleted and rewrote, so the next learning pass keeps it. A text
/// field emptied by hand goes back to being learned.
pub fn apply_edit(on_disk: &SpeakerProfile, edited: &SpeakerProfile, now: i64) -> SpeakerProfile {
    let mut out = on_disk.clone();
    let mut terms: Vec<String> = Vec::new();
    for t in &edited.terms {
        if !t.trim().is_empty() {
            push_unique(&mut terms, t);
        }
    }
    for t in &terms {
        if !contains(&on_disk.terms, t) {
            push_unique(&mut out.user_terms, t);
            remove(&mut out.removed_terms, t);
        }
    }
    for t in &on_disk.terms {
        if !contains(&terms, t) {
            push_unique(&mut out.removed_terms, t);
            remove(&mut out.user_terms, t);
        }
    }
    out.terms = terms;
    for name in TEXT_FIELDS {
        let new = field(edited, name).trim().to_string();
        if new == field(on_disk, name).trim() {
            continue;
        }
        if new.is_empty() {
            out.user_fields.retain(|f| f != name);
        } else if !out.user_fields.iter().any(|f| f == name) {
            out.user_fields.push(name.to_string());
        }
        *field_mut(&mut out, name) = new;
    }
    out.updated_at = now;
    out
}

/// A learning pass produced `learned`; put back what the user wrote in
/// `current` (the profile on disk now, which may have been edited while
/// the model was running).
pub fn keep_user_edits(learned: SpeakerProfile, current: &SpeakerProfile) -> SpeakerProfile {
    let mut out = learned;
    for name in &current.user_fields {
        *field_mut(&mut out, name) = field(current, name).to_string();
    }
    let mut terms: Vec<String> = Vec::new();
    for t in &current.user_terms {
        push_unique(&mut terms, t);
    }
    for t in &out.terms {
        if terms.len() >= MAX_TERMS.max(current.user_terms.len()) {
            break;
        }
        if !contains(&current.removed_terms, t) {
            push_unique(&mut terms, t);
        }
    }
    out.terms = terms;
    out.user_terms = current.user_terms.clone();
    out.removed_terms = current.removed_terms.clone();
    out.user_fields = current.user_fields.clone();
    out
}

impl SpeakerProfile {
    pub fn is_empty(&self) -> bool {
        self.topics.trim().is_empty()
            && self.terms.is_empty()
            && self.recognition.trim().is_empty()
            && self.style.trim().is_empty()
    }
}

fn path() -> Result<PathBuf> {
    Ok(super::settings::typeurvoice_data_dir()?.join("speaker_profile.json"))
}

pub fn load() -> SpeakerProfile {
    path()
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save(profile: &SpeakerProfile) -> Result<()> {
    let path = path()?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(profile)?)?;
    let _ = super::restrict_permissions(&tmp);
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

pub fn clear() -> Result<()> {
    let path = path()?;
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn learned(terms: &[&str], style: &str) -> SpeakerProfile {
        SpeakerProfile {
            topics: "learned topics".into(),
            terms: terms.iter().map(|t| t.to_string()).collect(),
            style: style.into(),
            ..Default::default()
        }
    }

    #[test]
    fn user_terms_survive_learning_and_deleted_ones_stay_gone() {
        let disk = learned(&["Tauri", "Whisper"], "direct");
        let mut edited = disk.clone();
        edited.terms = vec!["Tauri".into(), "Grafana".into(), "pull request".into()];
        let saved = apply_edit(&disk, &edited, 1);
        assert_eq!(saved.user_terms, vec!["Grafana", "pull request"]);
        assert_eq!(saved.removed_terms, vec!["Whisper"]);

        // The model drops the user's terms and brings Whisper back.
        let next = keep_user_edits(learned(&["Tauri", "whisper", "Postgres"], "x"), &saved);
        assert_eq!(next.terms, vec!["Grafana", "pull request", "Tauri", "Postgres"]);
        assert_eq!(next.user_terms, saved.user_terms);
    }

    #[test]
    fn hand_written_fields_are_kept_until_emptied() {
        let disk = learned(&[], "learned style");
        let mut edited = disk.clone();
        edited.style = "My own style".into();
        let saved = apply_edit(&disk, &edited, 1);
        assert_eq!(saved.user_fields, vec!["style"]);

        let next = keep_user_edits(learned(&[], "model style"), &saved);
        assert_eq!(next.style, "My own style");
        assert_eq!(next.topics, "learned topics");

        let mut cleared = next.clone();
        cleared.style = String::new();
        let saved = apply_edit(&next, &cleared, 2);
        assert!(saved.user_fields.is_empty());
        assert_eq!(keep_user_edits(learned(&[], "model style"), &saved).style, "model style");
    }

    #[test]
    fn re_adding_a_deleted_term_pins_it_again() {
        let disk = SpeakerProfile { removed_terms: vec!["VPS".into()], ..learned(&[], "") };
        let mut edited = disk.clone();
        edited.terms = vec!["vps".into()];
        let saved = apply_edit(&disk, &edited, 1);
        assert!(saved.removed_terms.is_empty());
        assert_eq!(saved.user_terms, vec!["vps"]);
    }
}
