use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    thread::ThreadId,
    time::{Duration, Instant},
};

static DIRECTORY: OnceLock<PathBuf> = OnceLock::new();
static GATE: Mutex<()> = Mutex::new(());
const LIMIT: u64 = 128 * 1024;

pub fn init(directory: PathBuf) {
    if fs::create_dir_all(&directory).is_err() || DIRECTORY.set(directory.clone()).is_err() { return; }
    if directory.join("running.json").exists() { record("Previous process ended without a clean-exit marker (crash, termination or shutdown)"); }
    let marker = serde_json::json!({"pid":std::process::id(),"started":chrono::Utc::now().to_rfc3339()});
    let _ = fs::write(directory.join("running.json"), marker.to_string());
    record("Started");
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Panic payloads can include private text; record only the source location.
        let location = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        record(&format!("Rust panic at {location}"));
        previous(info);
    }));
}
fn append(directory: &Path, message: &str) -> std::io::Result<()> {
    let path = directory.join("lifecycle.log");
    if fs::metadata(&path).is_ok_and(|m| m.len() >= LIMIT) {
        let previous = directory.join("lifecycle.previous.log");
        if previous.exists() { fs::remove_file(&previous)?; }
        fs::rename(&path, previous)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{} pid={} {}", chrono::Utc::now().to_rfc3339(), std::process::id(), message)?;
    file.sync_data()
}
pub fn record(message: &str) {
    if let (Some(directory), Ok(_guard)) = (DIRECTORY.get(), GATE.try_lock()) { let _ = append(directory, message); }
}
pub fn clean_exit() {
    record("Clean exit");
    if let Some(directory) = DIRECTORY.get() { let _ = fs::remove_file(directory.join("running.json")); }
}
/// Whether the close button only hides the window. Settings (`main`) is destroyed on close:
/// its WebView2 renderer (~55 MB) and, once no WebView is left, Chromium's GPU and browser
/// processes go with it. The tray keeps the process alive (`prevent_implicit_exit`) and
/// `open_settings` rebuilds the window on demand.
pub fn keep_on_close(label: &str) -> bool {
    !label.starts_with("media-") && !matches!(label, "main" | "details" | "import")
}
pub fn prevent_implicit_exit(code: Option<i32>) -> bool { code.is_none() }

// ---- WebView lifetimes -------------------------------------------------------------

/// Hidden dictation recorder: destroyed after this long without use (generation-cancelled
/// by any new show). `toggle_dictation` opens the microphone before the window is shown,
/// so a cold rebuild (~1 s) never loses audio.
pub const RECORDER_RELEASE_LEAN: Duration = Duration::from_secs(60);
pub const RECORDER_RELEASE_NORMAL: Duration = Duration::from_secs(300);
/// Hidden capture editor (`screen-ink` / `screen-tools`) after the last capture.
pub const EDITOR_RELEASE_LEAN: Duration = Duration::from_secs(45);
pub const EDITOR_RELEASE_NORMAL: Duration = Duration::from_secs(120);
/// A renderer that exits again within this window is not reloaded in a loop.
pub const RELOAD_GUARD: Duration = Duration::from_secs(30);
/// Longest wait for an asynchronous `destroy()` before a label can be rebuilt.
const RETIRE_WAIT: Duration = Duration::from_secs(3);
/// Entries older than this are stale: the destroy finished or never will.
const RETIRE_TTL: Duration = Duration::from_secs(10);

pub fn recorder_release_after(lean: bool) -> Duration {
    if lean { RECORDER_RELEASE_LEAN } else { RECORDER_RELEASE_NORMAL }
}
pub fn editor_release_after(lean: bool) -> Duration {
    if lean { EDITOR_RELEASE_LEAN } else { EDITOR_RELEASE_NORMAL }
}
/// Whether the hidden recorder holds nothing the user still needs. `phase`, `processing` and
/// `error` come from the engine; a hidden error is kept on the timed path (the user may
/// reopen it) but may be released under memory pressure, since the engine keeps the state.
pub fn recorder_idle(phase: &str, processing: bool, error: &str, release_with_error: bool) -> bool {
    !crate::health::busy(phase) && !processing && (release_with_error || error.is_empty())
}
/// Capture surfaces that are rebuilt on the next capture.
pub fn capture_window(label: &str) -> bool {
    ["screen-", "image-"].iter().any(|prefix| {
        label.strip_prefix(prefix).is_some_and(|rest| {
            matches!(rest, "ink" | "tools" | "hud") || rest.starts_with("select-") || rest.starts_with("freeze-")
        })
    })
}

static MAIN_THREAD: OnceLock<ThreadId> = OnceLock::new();
static RETIRING: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());
static RELOADED: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

/// Called once from `setup`, which runs on the thread that owns the event loop.
pub fn mark_main_thread() {
    let _ = MAIN_THREAD.set(std::thread::current().id());
}
fn on_main_thread() -> bool {
    MAIN_THREAD.get().is_some_and(|id| *id == std::thread::current().id())
}
fn retiring_entries() -> std::sync::MutexGuard<'static, Vec<(String, Instant)>> {
    let mut entries = RETIRING.lock().unwrap_or_else(|e| e.into_inner());
    entries.retain(|(_, at)| at.elapsed() < RETIRE_TTL);
    entries
}
pub fn is_retiring(label: &str) -> bool {
    retiring_entries().iter().any(|(name, _)| name == label)
}
fn forget(label: &str) {
    retiring_entries().retain(|(name, _)| name != label);
}
/// Destroys a WebView window and remembers it is going away. Tauri destroys through the
/// event loop, so the label stays registered (and reusable by mistake) until `Destroyed`.
pub fn retire<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) -> bool {
    let label = window.label().to_string();
    {
        let mut entries = retiring_entries();
        if entries.iter().any(|(name, _)| *name == label) { return false; }
        entries.push((label.clone(), Instant::now()));
    }
    if window.destroy().is_ok() {
        true
    } else {
        forget(&label);
        false
    }
}
/// The live window for `label`, or `None` when there is none (or it is being destroyed) so
/// the caller builds a fresh one. Off the main thread it waits, bounded, for a retiring
/// window to be gone; on the main thread it never blocks the loop that must destroy it.
pub fn usable<R: tauri::Runtime>(app: &tauri::AppHandle<R>, label: &str) -> Option<tauri::WebviewWindow<R>> {
    use tauri::Manager;
    if is_retiring(label) {
        if !on_main_thread() {
            let deadline = Instant::now() + RETIRE_WAIT;
            while app.get_webview_window(label).is_some() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        if app.get_webview_window(label).is_none() {
            forget(label);
            return None;
        }
        if on_main_thread() { return None; }
        // The destroy never completed: keep using the window instead of failing.
        forget(label);
    }
    app.get_webview_window(label)
}
fn claim_reload_at(map: &mut HashMap<String, Instant>, label: &str, now: Instant) -> bool {
    if map.get(label).is_some_and(|at| now.duration_since(*at) < RELOAD_GUARD) { return false; }
    map.insert(label.to_string(), now);
    true
}
/// Right to reload a crashed renderer now: at most once per `RELOAD_GUARD` per window.
pub fn claim_reload(label: &str) -> bool {
    let mut guard = RELOADED.lock().unwrap_or_else(|e| e.into_inner());
    claim_reload_at(guard.get_or_insert_with(HashMap::new), label, Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transient_editors_and_settings_are_released_but_tray_windows_survive() {
        for label in ["media-canvas-one", "media-canvas-two", "details", "import", "main"] { assert!(!keep_on_close(label)); }
        for label in ["recorder", "library", "screen-select-0", "screen-hud", "tray-menu"] { assert!(keep_on_close(label)); }
        assert!(prevent_implicit_exit(None));
        assert!(!prevent_implicit_exit(Some(0)));
        assert!(!prevent_implicit_exit(Some(1)));
    }
    #[test]
    fn light_mode_releases_webviews_sooner() {
        assert_eq!(recorder_release_after(true), Duration::from_secs(60));
        assert_eq!(recorder_release_after(false), Duration::from_secs(300));
        assert_eq!(editor_release_after(true), Duration::from_secs(45));
        assert_eq!(editor_release_after(false), Duration::from_secs(120));
        // The editor's second stage starts after the 45 s selector cleanup.
        assert!(editor_release_after(false) > Duration::from_secs(45));
    }
    #[test]
    fn recorder_is_kept_while_audio_or_an_error_needs_it() {
        for phase in ["recording", "paused", "processing"] { assert!(!recorder_idle(phase, false, "", true)); }
        assert!(!recorder_idle("idle", true, "", true));
        assert!(!recorder_idle("done", false, "Sin micrófono", false));
        assert!(recorder_idle("done", false, "Sin micrófono", true));
        assert!(recorder_idle("idle", false, "", false));
    }
    #[test]
    fn capture_surfaces_are_recognised_without_touching_other_windows() {
        for label in ["screen-ink", "screen-tools", "image-ink", "image-tools", "screen-hud", "screen-select-0", "image-freeze-2"] {
            assert!(capture_window(label), "{label}");
        }
        for label in ["main", "recorder", "library", "tray-menu", "screen", "media-1", "video-trim-1", "screen-recorder"] {
            assert!(!capture_window(label), "{label}");
        }
    }
    #[test]
    fn crashed_renderer_is_reloaded_at_most_once_per_guard_window() {
        let mut map = HashMap::new();
        let start = Instant::now();
        assert!(claim_reload_at(&mut map, "main", start));
        assert!(!claim_reload_at(&mut map, "main", start + Duration::from_secs(5)));
        assert!(claim_reload_at(&mut map, "recorder", start + Duration::from_secs(5)));
        assert!(claim_reload_at(&mut map, "main", start + RELOAD_GUARD));
    }
    #[test]
    fn retiring_labels_are_tracked_until_they_expire() {
        let label = format!("test-retire-{}", uuid::Uuid::new_v4());
        retiring_entries().push((label.clone(), Instant::now()));
        assert!(is_retiring(&label));
        forget(&label);
        assert!(!is_retiring(&label));
        retiring_entries().push((label.clone(), Instant::now() - RETIRE_TTL));
        assert!(!is_retiring(&label), "stale entries must not block a label forever");
    }
    #[test]
    fn retired_window_is_marked_once_until_it_is_gone() {
        let app = tauri::test::mock_app();
        let label = format!("retire-mock-{}", uuid::Uuid::new_v4().simple());
        let window = tauri::WebviewWindowBuilder::new(&app, &label, Default::default()).build().unwrap();
        assert!(!is_retiring(&label));
        assert!(usable(app.handle(), &label).is_some());
        assert!(retire(&window));
        assert!(is_retiring(&label));
        assert!(!retire(&window), "a second destroy of the same window is a no-op");
        forget(&label);
    }
    #[test]
    fn logs_rotate_to_one_bounded_backup() {
        let directory = std::env::temp_dir().join(format!("whispera-lifecycle-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("lifecycle.log"), vec![b'x'; LIMIT as usize]).unwrap();
        append(&directory, "test").unwrap();
        assert_eq!(fs::metadata(directory.join("lifecycle.previous.log")).unwrap().len(), LIMIT);
        assert!(fs::metadata(directory.join("lifecycle.log")).unwrap().len() < 1024);
        fs::remove_dir_all(directory).unwrap();
    }
}
