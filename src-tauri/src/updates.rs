//! In-place app updates from GitHub Releases (tauri-plugin-updater).
//!
//! Flow: a background loop checks `latest.json` (a minute after launch, then
//! every 6 hours) while `auto_update` is on; "Check for updates" in Settings
//! does the same on demand. A newer version is downloaded right away — the
//! plugin verifies its Ed25519 signature against the `pubkey` in
//! tauri.conf.json — and kept in memory as `Ready`. It is installed:
//! - on "Restart to Update" (tray / Settings): install, then relaunch, or
//! - on Quit, if the app folder is writable without a password prompt.
//!
//! Never mid-recording, and never a silent restart: TypeUrVoice is a
//! menu-bar app, and an unannounced relaunch would cut off a dictation.

use serde::Serialize;
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::log_to_file;

const FIRST_CHECK_AFTER: Duration = Duration::from_secs(60);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Phase {
    /// Dev build, or no signing key configured yet.
    Unavailable { reason: String },
    Idle,
    Checking,
    UpToDate,
    Downloading { version: String, progress: f32 },
    Ready { version: String, notes: Option<String> },
    Installing { version: String },
    Error { message: String },
}

#[derive(Default)]
pub struct Updates {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    phase: Option<Phase>,
    ready: Option<(Update, Vec<u8>)>,
}

impl Updates {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Why updates can't run in this build, if they can't.
fn unavailable_reason<R: Runtime>(app: &AppHandle<R>) -> Option<String> {
    let pubkey = app
        .config()
        .plugins
        .0
        .get("updater")
        .and_then(|v| v.get("pubkey"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if pubkey.trim().is_empty() {
        return Some("Updates aren't set up in this build.".into());
    }
    if bundle_path().is_none() {
        return Some("Updates only work in the installed app.".into());
    }
    None
}

/// `/Applications/TypeUrVoice.app` when running from a bundle, else `None`.
fn bundle_path() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let bundle = exe.parent()?.parent()?.parent()?; // MacOS → Contents → .app
    (bundle.extension()? == "app").then(|| bundle.to_path_buf())
}

pub fn status<R: Runtime>(app: &AppHandle<R>) -> Phase {
    if let Some(reason) = unavailable_reason(app) {
        return Phase::Unavailable { reason };
    }
    app.state::<Updates>().lock().phase.clone().unwrap_or(Phase::Idle)
}

/// Version waiting to be installed, for the tray item.
pub fn ready_version<R: Runtime>(app: &AppHandle<R>) -> Option<String> {
    let u = app.try_state::<Updates>()?;
    let inner = u.lock();
    inner.ready.as_ref().map(|(update, _)| update.version.clone())
}

fn set_phase<R: Runtime>(app: &AppHandle<R>, phase: Phase) {
    app.state::<Updates>().lock().phase = Some(phase.clone());
    let _ = app.emit("update-status", &phase);
}

/// Background loop started from `setup()`.
pub async fn run_background<R: Runtime>(app: AppHandle<R>) {
    if let Some(reason) = unavailable_reason(&app) {
        log_to_file(&format!("Updates: off ({reason})"));
        return;
    }
    tokio::time::sleep(FIRST_CHECK_AFTER).await;
    loop {
        let enabled = app
            .state::<crate::state::SharedSettings>()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .auto_update;
        if enabled {
            check_and_download(&app, false).await;
        }
        tokio::time::sleep(CHECK_EVERY).await;
    }
}

/// Check for a newer version and download it. `manual` = the user clicked
/// "Check for updates" (shows errors; no notification).
pub async fn check_and_download<R: Runtime>(app: &AppHandle<R>, manual: bool) -> Phase {
    if let Some(reason) = unavailable_reason(app) {
        return Phase::Unavailable { reason };
    }
    {
        let state = app.state::<Updates>();
        let mut inner = state.lock();
        match &inner.phase {
            // Already busy, or already waiting for a restart.
            Some(p @ (Phase::Checking | Phase::Downloading { .. } | Phase::Installing { .. })) => return p.clone(),
            Some(p @ Phase::Ready { .. }) if !manual => return p.clone(),
            _ => {}
        }
        inner.phase = Some(Phase::Checking);
    }
    let _ = app.emit("update-status", &Phase::Checking);

    let update = match app.updater().map_err(|e| e.to_string()) {
        Ok(updater) => updater.check().await.map_err(|e| e.to_string()),
        Err(e) => Err(e),
    };
    let update = match update {
        Ok(Some(u)) => u,
        Ok(None) => {
            // A manual check while Ready shouldn't forget the download.
            let phase = app
                .state::<Updates>()
                .lock()
                .ready
                .as_ref()
                .map(|(u, _)| Phase::Ready { version: u.version.clone(), notes: u.body.clone() })
                .unwrap_or(Phase::UpToDate);
            set_phase(app, phase.clone());
            return phase;
        }
        Err(e) => return fail(app, &format!("Couldn't check for updates: {e}"), manual),
    };

    let already = app.state::<Updates>().lock().ready.as_ref().map(|(u, _)| u.version.clone());
    if already.as_deref() == Some(update.version.as_str()) {
        let phase = Phase::Ready { version: update.version.clone(), notes: update.body.clone() };
        set_phase(app, phase.clone());
        return phase;
    }

    let version = update.version.clone();
    log_to_file(&format!("Updates: downloading {version}"));
    set_phase(app, Phase::Downloading { version: version.clone(), progress: 0.0 });
    let mut received = 0usize;
    let mut last_step = 0u32;
    let progress_app = app.clone();
    let progress_version = version.clone();
    let bytes = update
        .download(
            move |chunk, total| {
                received += chunk;
                if let Some(total) = total.filter(|t| *t > 0) {
                    let p = (received as f32 / total as f32).min(1.0);
                    let step = (p * 50.0) as u32; // emit every 2%
                    if step != last_step {
                        last_step = step;
                        set_phase(&progress_app, Phase::Downloading { version: progress_version.clone(), progress: p });
                    }
                }
            },
            || {},
        )
        .await;
    let bytes = match bytes {
        Ok(b) => b,
        Err(e) => return fail(app, &format!("Couldn't download TypeUrVoice {version}: {e}"), manual),
    };

    log_to_file(&format!("Updates: {version} downloaded and verified ({} KB)", bytes.len() / 1024));
    let notes = update.body.clone();
    app.state::<Updates>().lock().ready = Some((update, bytes));
    let phase = Phase::Ready { version: version.clone(), notes };
    set_phase(app, phase.clone());
    crate::tray::refresh_menu(app);
    if !manual {
        use tauri_plugin_notification::NotificationExt;
        let _ = app
            .notification()
            .builder()
            .title(format!("TypeUrVoice {version} is ready"))
            .body("It installs when you quit, or choose Restart to Update in the menu bar.")
            .show();
    }
    phase
}

fn fail<R: Runtime>(app: &AppHandle<R>, message: &str, manual: bool) -> Phase {
    log_to_file(&format!("Updates: {message}"));
    // A background failure (offline, GitHub down) is not worth a red line in
    // Settings — the next check will retry. Keep what we had.
    let phase = if manual {
        Phase::Error { message: message.to_string() }
    } else {
        app.state::<Updates>()
            .lock()
            .ready
            .as_ref()
            .map(|(u, _)| Phase::Ready { version: u.version.clone(), notes: u.body.clone() })
            .unwrap_or(Phase::Idle)
    };
    set_phase(app, phase.clone());
    phase
}

/// Install the downloaded update and relaunch. Refuses while recording.
pub async fn install_and_restart<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let busy = app
        .state::<crate::state::SharedState>()
        .lock()
        .map(|s| matches!(s.recording_state, crate::state::RecordingState::Recording | crate::state::RecordingState::Processing))
        .unwrap_or_else(|e| matches!(e.into_inner().recording_state, crate::state::RecordingState::Recording | crate::state::RecordingState::Processing));
    if busy {
        return Err("Finish the current recording first.".into());
    }
    let Some((update, bytes)) = app.state::<Updates>().lock().ready.take() else {
        return Err("No update has been downloaded.".into());
    };
    let version = update.version.clone();
    set_phase(app, Phase::Installing { version: version.clone() });
    log_to_file(&format!("Updates: installing {version}"));
    // Off the main thread: when /Applications isn't writable the plugin asks
    // for a password on the main thread and waits for it.
    let result = tauri::async_runtime::spawn_blocking(move || match update.install(&bytes) {
        Ok(()) => Ok(()),
        Err(e) => Err((e.to_string(), update, bytes)),
    })
    .await
    .map_err(|e| e.to_string())?;
    if let Err((e, update, bytes)) = result {
        log_to_file(&format!("Updates: install failed: {e}"));
        let notes = update.body.clone();
        app.state::<Updates>().lock().ready = Some((update, bytes));
        set_phase(app, Phase::Ready { version, notes });
        return Err(format!("Couldn't install the update: {e}"));
    }
    log_to_file(&format!("Updates: installed {version} — relaunching"));
    relaunch_after_exit();
    quit(app);
    Ok(())
}

/// Called from `RunEvent::Exit`: install a downloaded update on the way out,
/// but only when no password prompt is needed (the main thread is ending).
pub fn install_on_exit<R: Runtime>(app: &AppHandle<R>) {
    let Some(updates) = app.try_state::<Updates>() else { return };
    let Some((update, bytes)) = updates.lock().ready.take() else { return };
    let writable = bundle_path()
        .and_then(|b| b.parent().map(|p| p.to_path_buf()))
        .is_some_and(|dir| dir_writable(&dir));
    if !writable {
        log_to_file(&format!(
            "Updates: {} not installed on quit (the app folder needs a password) — use Restart to Update",
            update.version
        ));
        return;
    }
    match update.install(&bytes) {
        Ok(()) => log_to_file(&format!("Updates: installed {} on quit", update.version)),
        Err(e) => log_to_file(&format!("Updates: install on quit failed: {e}")),
    }
}

fn dir_writable(dir: &std::path::Path) -> bool {
    let probe = dir.join(format!(".typeurvoice-write-test-{}", std::process::id()));
    let ok = std::fs::File::create(&probe).is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// `sh -c` script: $1 our pid, $2 the .app, $3 crash.log, $4 `open`.
///
/// For a moment after our pid is gone, macOS still lists the app as running.
/// `open` then messages the dead copy instead of starting the new one and
/// fails with error -600 (seen on the 0.2.0 → 0.2.1 update), so give it a
/// moment and retry until it works.
const RELAUNCH_SCRIPT: &str = r#"
while kill -0 "$1" 2>/dev/null; do sleep 0.2; done
sleep 0.5
n=1
until "$4" "$2"; do
  if [ "$n" -ge 20 ]; then
    echo "[$(date +%s)] Updates: couldn't reopen the app after $n tries" >> "$3"
    exit 1
  fi
  n=$((n + 1))
  sleep 0.5
done
if [ "$n" -gt 1 ]; then
  echo "[$(date +%s)] Updates: reopened the app on try $n" >> "$3"
fi
"#;

/// Open the (new) app once this process is gone. A detached shell waits for
/// our pid to exit, so `open` starts a fresh copy instead of focusing us.
fn relaunch_after_exit() {
    let Some(bundle) = bundle_path() else { return };
    let log = crate::storage::settings::typeurvoice_data_dir()
        .map(|d| d.join("crash.log"))
        .unwrap_or_else(|_| "/dev/null".into());
    let spawned = std::process::Command::new("/bin/sh")
        .args(["-c", RELAUNCH_SCRIPT, "sh", &std::process::id().to_string()])
        .arg(&bundle)
        .arg(&log)
        .arg("/usr/bin/open")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Err(e) = spawned {
        log_to_file(&format!("Updates: couldn't schedule relaunch: {e}"));
    }
}

/// The same intentional quit as the tray's "Quit TypeUrVoice".
fn quit<R: Runtime>(app: &AppHandle<R>) {
    if let Some(flag) = app.try_state::<crate::state::QuitFlag>() {
        flag.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    app.exit(0);
}

#[cfg(all(test, unix))]
mod tests {
    use super::RELAUNCH_SCRIPT;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    /// `open` fails while macOS still lists the old copy; the script retries.
    #[test]
    fn relaunch_retries_until_open_succeeds() {
        let dir = std::env::temp_dir().join(format!("typeurvoice relaunch {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Stand-in for `open`: notes each call, succeeds on the third.
        let opener = dir.join("open");
        std::fs::write(&opener, "#!/bin/sh\necho x >> \"$1.calls\"\n[ $(wc -l < \"$1.calls\") -ge 3 ]\n").unwrap();
        std::fs::set_permissions(&opener, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (app, log) = (dir.join("My App.app"), dir.join("crash.log"));

        // A process that has already exited stands in for the old copy.
        let mut old = Command::new("/usr/bin/true").spawn().unwrap();
        let pid = old.id().to_string();
        old.wait().unwrap();

        let status = Command::new("/bin/sh")
            .args(["-c", RELAUNCH_SCRIPT, "sh", &pid])
            .args([&app, &log, &opener])
            .status().unwrap();
        let calls = std::fs::read_to_string(dir.join("My App.app.calls")).unwrap().lines().count();
        let logged = std::fs::read_to_string(&log).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert!(status.success());
        assert_eq!(calls, 3);
        assert!(logged.contains("reopened the app on try 3"), "{logged}");
    }
}
