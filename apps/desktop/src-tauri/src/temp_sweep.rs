//! Orphan temporary-file cleanup inspired by Lightsper (`temp_sweep.rs`) and Hex (`retention.rs`).
//!
//! Removes stale Whispera-owned temp artifacts left behind by crashes, forced closes,
//! or interrupted conversions/downloads:
//! - `%TEMP%\whispera-import-<uuid>` (audio compaction scratch dirs)
//! - `%TEMP%\whispera-trim-<uuid>` / `%TEMP%\whispera-convert-<uuid>`
//! - `<app_cache_dir>\trim-speech\<uuid>` (video selection transcription scratch)
//! - `<models_dir>\*.part` (abandoned local model downloads when no download is active)
//!
//! Safety guarantees:
//! - Only exact Whispera naming shapes are matched.
//! - Entries must be strictly older than `max_age` (24 h on automatic startup sweep).
//! - Symbolic links / Windows junctions are never followed or removed.
//! - Uses `started.min(now)` reference clock so clock changes or sleep never mark
//!   fresh files created during startup as stale.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tauri::Manager;

pub const LEFTOVER_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const START_DELAY: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SweepReport {
    pub removed: usize,
    pub freed_bytes: u64,
}

fn is_hyphenated_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn entry_kind(path: &Path) -> Option<(EntryKind, fs::Metadata)> {
    let meta = fs::symlink_metadata(path).ok()?;
    if is_reparse_or_symlink(&meta) {
        return Some((EntryKind::Other, meta));
    }
    let kind = if meta.is_dir() {
        EntryKind::Dir
    } else if meta.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    };
    Some((kind, meta))
}

/// Exact Whispera scratch shapes inside the OS temp folder (`std::env::temp_dir()`).
pub fn is_os_temp_leftover(name: &str, kind: EntryKind) -> bool {
    if kind != EntryKind::Dir {
        return false;
    }
    for prefix in ["whispera-import-", "whispera-trim-", "whispera-convert-"] {
        if let Some(rest) = name.strip_prefix(prefix) {
            if is_hyphenated_uuid(rest) {
                return true;
            }
        }
    }
    false
}

/// Exact Whispera scratch shapes inside `<app_cache_dir>/trim-speech/`.
pub fn is_trim_speech_leftover(name: &str, kind: EntryKind) -> bool {
    kind == EntryKind::Dir && is_hyphenated_uuid(name)
}

/// Abandoned partial model downloads (`*.gguf.part` / `*.bin.part`) inside the models folder.
pub fn is_model_part_leftover(name: &str, kind: EntryKind) -> bool {
    if kind != EntryKind::File {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".gguf.part") || lower.ends_with(".bin.part")
}

pub fn is_stale(
    modified: Option<SystemTime>,
    now: SystemTime,
    max_age: Duration,
) -> bool {
    let Some(age) = modified.and_then(|m| now.duration_since(m).ok()) else {
        return false;
    };
    age > max_age
}

pub fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if is_reparse_or_symlink(&meta) {
        return 0;
    }
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let mut total = 0u64;
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            total = total.saturating_add(dir_size_bytes(&entry.path()));
        }
    }
    total
}

fn sweep_matching(
    dir: &Path,
    now: SystemTime,
    max_age: Duration,
    matcher: fn(&str, EntryKind) -> bool,
) -> SweepReport {
    let Ok(entries) = fs::read_dir(dir) else {
        return SweepReport::default();
    };
    let mut report = SweepReport::default();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some((kind, meta)) = entry_kind(&path) else {
            continue;
        };
        if !matcher(&name, kind) {
            continue;
        }
        if !is_stale(meta.modified().ok(), now, max_age) {
            continue;
        }
        let bytes = dir_size_bytes(&path);
        let ok = match kind {
            EntryKind::Dir => fs::remove_dir_all(&path).is_ok(),
            EntryKind::File => fs::remove_file(&path).is_ok(),
            EntryKind::Other => false,
        };
        if ok {
            report.removed += 1;
            report.freed_bytes = report.freed_bytes.saturating_add(bytes);
        }
    }
    report
}

fn measure_matching(dir: &Path, matcher: fn(&str, EntryKind) -> bool) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some((kind, _)) = entry_kind(&path) else {
            continue;
        };
        if matcher(&name, kind) {
            total = total.saturating_add(dir_size_bytes(&path));
        }
    }
    total
}

fn sweep_reference(started: SystemTime, now: SystemTime) -> SystemTime {
    started.min(now)
}

fn trim_speech_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    app.path()
        .app_cache_dir()
        .ok()
        .map(|d| d.join("trim-speech"))
}

fn models_dir_safe() -> Option<PathBuf> {
    crate::profile::database_path()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("models")))
}

/// Measures bytes currently held by Whispera-owned temp artifacts.
pub fn measure_temp_bytes(app: &tauri::AppHandle, custom_models_dir: Option<&Path>) -> u64 {
    let mut total = measure_matching(&std::env::temp_dir(), is_os_temp_leftover);
    if let Some(trim_dir) = trim_speech_dir(app) {
        total = total.saturating_add(measure_matching(&trim_dir, is_trim_speech_leftover));
    }
    if let Some(dir) = custom_models_dir.or_else(|| None) {
        total = total.saturating_add(measure_matching(dir, is_model_part_leftover));
    } else if let Some(dir) = models_dir_safe() {
        total = total.saturating_add(measure_matching(&dir, is_model_part_leftover));
    }
    total
}

/// Runs a sweep over all Whispera temp locations using `max_age`.
pub fn sweep_all(
    app: &tauri::AppHandle,
    custom_models_dir: Option<&Path>,
    now: SystemTime,
    max_age: Duration,
) -> SweepReport {
    let mut total = sweep_matching(&std::env::temp_dir(), now, max_age, is_os_temp_leftover);
    if let Some(trim_dir) = trim_speech_dir(app) {
        let r = sweep_matching(&trim_dir, now, max_age, is_trim_speech_leftover);
        total.removed += r.removed;
        total.freed_bytes = total.freed_bytes.saturating_add(r.freed_bytes);
    }
    if !crate::local_asr::install_busy() {
        let dirs: Vec<PathBuf> = [
            custom_models_dir.map(Path::to_path_buf),
            models_dir_safe(),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mut seen = std::collections::HashSet::new();
        for dir in dirs {
            let key = dir.canonicalize().unwrap_or(dir.clone());
            if seen.insert(key) {
                let r = sweep_matching(&dir, now, max_age, is_model_part_leftover);
                total.removed += r.removed;
                total.freed_bytes = total.freed_bytes.saturating_add(r.freed_bytes);
            }
        }
    }
    total
}

/// Runs one delayed startup sweep in the background without slowing app launch.
pub fn start(app: &tauri::AppHandle) {
    let app = app.clone();
    let started = SystemTime::now();
    let _ = std::thread::Builder::new()
        .name("whispera-temp-sweep".into())
        .spawn(move || {
            std::thread::sleep(START_DELAY);
            let now = sweep_reference(started, SystemTime::now());
            let custom = app
                .state::<crate::storage::Store>()
                .get::<crate::storage::Settings>("settings")
                .ok()
                .map(|s| s.models_dir.trim().to_owned())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from);
            let report = sweep_all(&app, custom.as_deref(), now, LEFTOVER_MAX_AGE);
            if report.removed > 0 {
                let mb = report.freed_bytes as f64 / 1_048_576.0;
                let _ = app.state::<crate::storage::Store>().event(&format!(
                    "Limpieza temporal al inicio: {} restos eliminados ({mb:.1} MB liberados)",
                    report.removed
                ));
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "01234567-89ab-cdef-0123-456789abcdef";

    #[test]
    fn matches_only_exact_whispera_temp_shapes() {
        assert!(is_os_temp_leftover(&format!("whispera-import-{UUID}"), EntryKind::Dir));
        assert!(is_os_temp_leftover(&format!("whispera-trim-{UUID}"), EntryKind::Dir));
        assert!(is_os_temp_leftover(&format!("whispera-convert-{UUID}"), EntryKind::Dir));
        assert!(!is_os_temp_leftover(&format!("whispera-import-{UUID}"), EntryKind::File));
        assert!(!is_os_temp_leftover(&format!("whispera-import-{UUID}"), EntryKind::Other));
        assert!(!is_os_temp_leftover("whispera-import-notauuid", EntryKind::Dir));
        assert!(!is_os_temp_leftover("random-folder", EntryKind::Dir));

        assert!(is_trim_speech_leftover(UUID, EntryKind::Dir));
        assert!(!is_trim_speech_leftover(UUID, EntryKind::File));
        assert!(!is_trim_speech_leftover("notes", EntryKind::Dir));

        assert!(is_model_part_leftover("parakeet.gguf.part", EntryKind::File));
        assert!(is_model_part_leftover("whisper.BIN.PART", EntryKind::File));
        assert!(!is_model_part_leftover("parakeet.gguf", EntryKind::File));
        assert!(!is_model_part_leftover("parakeet.gguf.part", EntryKind::Dir));
    }

    #[test]
    fn sweeps_stale_entries_and_preserves_fresh_and_unrelated_entries() {
        let root = std::env::temp_dir().join(format!("whispera-sweep-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();

        let leftover = root.join(format!("whispera-import-{UUID}"));
        fs::create_dir_all(&leftover).unwrap();
        fs::write(leftover.join("audio.ogg"), vec![7u8; 4096]).unwrap();

        let unrelated = root.join("my-important-folder");
        fs::create_dir_all(&unrelated).unwrap();
        fs::write(unrelated.join("keep.txt"), b"keep").unwrap();

        // With 24h max_age, fresh leftover stays untouched.
        let fresh = sweep_matching(&root, SystemTime::now(), LEFTOVER_MAX_AGE, is_os_temp_leftover);
        assert_eq!(fresh.removed, 0);
        assert!(leftover.exists());

        // Advancing reference clock past 24h removes only the matching leftover.
        let future = SystemTime::now() + LEFTOVER_MAX_AGE + Duration::from_secs(60);
        let swept = sweep_matching(&root, future, LEFTOVER_MAX_AGE, is_os_temp_leftover);
        assert_eq!(swept.removed, 1);
        assert!(swept.freed_bytes >= 4096);
        assert!(!leftover.exists());
        assert!(unrelated.exists());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn reference_clock_never_advances_past_startup_on_clock_jump() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000);
        let t1 = t0 + Duration::from_secs(500);
        assert_eq!(sweep_reference(t0, t1), t0);
        assert_eq!(sweep_reference(t1, t0), t0);
    }
}
