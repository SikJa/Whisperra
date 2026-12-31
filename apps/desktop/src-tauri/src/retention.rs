//! Native automatic retention, two-tier audio/text cleanup, disk quota enforcement,
//! orphan temp sweep, and on-demand storage management.
#[path = "temp_sweep.rs"]
pub(crate) mod temp_sweep;

use crate::{
    audio::Manifest,
    engine::Engine,
    storage::{Settings, Store},
};
use chrono::{DateTime, Duration, FixedOffset, NaiveDateTime, TimeZone, Utc};
use serde::Serialize;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::SystemTime,
};
use tauri::Manager;

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageUsage {
    pub recordings_bytes: u64,
    pub screen_recordings_bytes: u64,
    pub shared_bytes: u64,
    pub library_bytes: u64,
    pub models_bytes: u64,
    pub temp_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanSummary {
    pub recordings_removed: usize,
    pub history_removed: usize,
    pub screen_removed: usize,
    pub shared_removed: usize,
    pub temp_removed: usize,
    pub orphans_removed: usize,
    pub freed_bytes: u64,
}

fn date(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value).map(|d| d.with_timezone(&Utc)).ok().or_else(|| {
        // Legacy history used Argentina local time without an offset.
        let local = NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f").ok()?;
        FixedOffset::west_opt(3 * 3600)?.from_local_datetime(&local).single().map(|d| d.with_timezone(&Utc))
    })
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    { metadata.file_type().is_symlink() }
}

fn newest(path: &Path, latest: &mut DateTime<Utc>) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if is_link(&metadata) { return Err("Enlace inesperado en una grabacion".into()); }
    if let Ok(modified) = metadata.modified() { *latest = (*latest).max(modified.into()); }
    if metadata.is_dir() {
        for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
            newest(&entry.map_err(|e| e.to_string())?.path(), latest)?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub fn clean(store: &Store, recordings: &Path, now: DateTime<Utc>) -> Result<(usize, usize), String> {
    let (removed, history_removed, _) = clean_with_policy(store, recordings, 48, 2, now)?;
    Ok((removed, history_removed))
}

/// Two-tier dictation retention (inspired by Hex):
/// - Heavy raw audio folders (`recordings/<uuid>`) expire after `audio_hours` (`0` = never).
/// - Lightweight transcript text rows in SQLite `history` expire separately after `text_days` (`0` = keep forever).
/// Returns `(recordings_removed, history_removed, freed_bytes)`.
pub fn clean_with_policy(
    store: &Store,
    recordings: &Path,
    audio_hours: u32,
    text_days: u32,
    now: DateTime<Utc>,
) -> Result<(usize, usize, u64), String> {
    if is_link(&fs::symlink_metadata(recordings).map_err(|e| e.to_string())?) {
        return Err("Enlace inesperado en recordings".into());
    }
    // Migration restores historical text without resurrecting expired audio.
    // Keep those original rows until the user explicitly removes them.
    let preserved: Vec<String> = store.get("unified_preserved_history")?;
    let dates: HashMap<String, Option<DateTime<Utc>>> = {
        let conn = store.0.lock().map_err(|_| "Base de datos ocupada")?;
        let mut stmt = conn.prepare("SELECT id,timestamp FROM history").map_err(|e| e.to_string())?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(|e| e.to_string())?;
        rows.map(|row| row.map(|(id, timestamp)| (id, date(&timestamp)))).collect::<Result<_, _>>().map_err(|e| e.to_string())?
    };
    // Perform all filesystem traversal and deletion without holding `store.0`.
    let canonical_root = recordings.canonicalize().map_err(|e| e.to_string())?;
    let mut removed = 0;
    let mut freed_bytes = 0u64;
    if audio_hours > 0 {
        let audio_cutoff = now - Duration::hours(i64::from(audio_hours));
        for entry in fs::read_dir(recordings).map_err(|e| e.to_string())? {
            let folder = entry.map_err(|e| e.to_string())?.path();
            let id = folder.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if uuid::Uuid::parse_str(id).map(|u| u.to_string() != id).unwrap_or(true) { continue; }
            let metadata = fs::symlink_metadata(&folder).map_err(|e| e.to_string())?;
            if !metadata.is_dir() || is_link(&metadata) { continue; }
            if !folder.join("completed.json").exists() && !folder.join("cancelled.json").exists() { continue; }
            let manifest: Manifest = match fs::read(folder.join("session.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()) { Some(m) => m, None => continue };
            if manifest.id != id { continue; }
            let Some(mut latest) = date(&manifest.created_at) else { continue; };
            match dates.get(id) {
                Some(Some(d)) => latest = latest.max(*d),
                Some(None) => continue,
                None => {}
            }
            // Completed recently, even if recording started earlier: preserve it.
            if newest(&folder, &mut latest).is_err() || latest >= audio_cutoff { continue; }
            if folder.canonicalize().map_err(|e| e.to_string())?.parent() != Some(canonical_root.as_path()) { return Err("Grabacion fuera de la carpeta esperada".into()); }
            let size = temp_sweep::dir_size_bytes(&folder);
            fs::remove_dir_all(&folder).map_err(|e| e.to_string())?;
            removed += 1;
            freed_bytes = freed_bytes.saturating_add(size);
        }
    }
    let mut history_removed = 0;
    if text_days > 0 {
        let text_cutoff = now - Duration::days(i64::from(text_days));
        let expired_history: Vec<String> = dates
            .into_iter()
            .filter(|(id, timestamp)| {
                !preserved.contains(id)
                    && uuid::Uuid::parse_str(id).is_ok()
                    && !recordings.join(id).exists()
                    && timestamp.map(|d| d < text_cutoff).unwrap_or(false)
            })
            .map(|(id, _)| id)
            .collect();
        if !expired_history.is_empty() {
            let conn = store.0.lock().map_err(|_| "Base de datos ocupada")?;
            let mut stmt = conn.prepare("DELETE FROM history WHERE id=?1").map_err(|e| e.to_string())?;
            for id in &expired_history {
                history_removed += stmt.execute([id]).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok((removed, history_removed, freed_bytes))
}

/// Removes finished screen-capture sessions from disk once they expire. The library
/// only drops its entries, so without this the videos would stay behind forever.
/// Sessions still referenced by the library or awaiting recovery are kept.
pub fn clean_screen(root: &Path, hours: i64, live: &[String], now: DateTime<Utc>) -> Result<usize, String> {
    if hours == 0 || !root.exists() { return Ok(0); }
    if is_link(&fs::symlink_metadata(root).map_err(|e| e.to_string())?) {
        return Err("Enlace inesperado en screen-recordings".into());
    }
    let cutoff = now - Duration::hours(hours);
    let canonical_root = root.canonicalize().map_err(|e| e.to_string())?;
    let mut removed = 0;
    for entry in fs::read_dir(root).map_err(|e| e.to_string())? {
        let folder = entry.map_err(|e| e.to_string())?.path();
        let id = folder.file_name().and_then(|s| s.to_str()).unwrap_or("").to_owned();
        if uuid::Uuid::parse_str(&id).is_err() { continue; }
        let Ok(metadata) = fs::symlink_metadata(&folder) else { continue; };
        if !metadata.is_dir() || is_link(&metadata) { continue; }
        // A failure note is only worth keeping while there are originals to recover.
        let recoverable = folder.join("recovery-error.txt").exists() && crate::capture_finalize::originals(&folder) > 0;
        if recoverable || live.iter().any(|item| item.contains(&id)) { continue; }
        let mut latest = DateTime::<Utc>::MIN_UTC;
        if newest(&folder, &mut latest).is_err() || latest >= cutoff { continue; }
        if folder.canonicalize().map_err(|e| e.to_string())?.parent() != Some(canonical_root.as_path()) {
            return Err("Sesion de video fuera de la carpeta esperada".into());
        }
        // A file still open elsewhere must not stop the remaining sessions.
        if fs::remove_dir_all(&folder).is_ok() { removed += 1; }
    }
    Ok(removed)
}

/// Removes expired shared export packages (`Videos/Whispera/Compartir/<16-hex>`)
/// using the same retention window configured for Library video sessions.
/// Only directories matching the 16-char lowercase hex hash generated by
/// `video_transcript::share_files` are touched; unrelated folders are ignored.
pub fn clean_shared(root: &Path, hours: i64, now: DateTime<Utc>) -> Result<usize, String> {
    if hours == 0 || !root.exists() {
        return Ok(0);
    }
    if is_link(&fs::symlink_metadata(root).map_err(|e| e.to_string())?) {
        return Err("Enlace inesperado en Compartir".into());
    }
    let cutoff = now - Duration::hours(hours);
    let canonical_root = root.canonicalize().map_err(|e| e.to_string())?;
    let mut removed = 0;
    for entry in fs::read_dir(root).map_err(|e| e.to_string())? {
        let folder = entry.map_err(|e| e.to_string())?.path();
        let name = folder.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.len() != 16 || !name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(&folder) else {
            continue;
        };
        if !metadata.is_dir() || is_link(&metadata) {
            continue;
        }
        let mut latest = DateTime::<Utc>::MIN_UTC;
        if newest(&folder, &mut latest).is_err() || latest >= cutoff {
            continue;
        }
        // A package deleted or re-shared meanwhile is skipped, not a reason to stop the sweep.
        let Ok(canonical_folder) = folder.canonicalize() else {
            continue;
        };
        if canonical_folder.parent() != Some(canonical_root.as_path()) {
            return Err("Paquete compartido fuera de la carpeta esperada".into());
        }
        if fs::remove_dir_all(&folder).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum QuotaBucket {
    Recording,
    Screen,
    Shared,
}

struct QuotaCandidate {
    bucket: QuotaBucket,
    path: PathBuf,
    bytes: u64,
    modified: DateTime<Utc>,
}

/// Enforces a soft disk quota (`quota_bytes`) across finished dictation recordings,
/// unpinned screen-recording sessions, and shared export packages by deleting the
/// oldest eligible sessions first until total size fits under the cap.
/// Never touches pinned library items, pending recoveries, symlinks, or unrelated folders.
pub fn enforce_quota(
    recordings: Option<&Path>,
    screen_root: Option<&Path>,
    shared_root: Option<&Path>,
    live_screen: &[String],
    quota_bytes: u64,
) -> (usize, usize, usize, u64) {
    if quota_bytes == 0 {
        return (0, 0, 0, 0);
    }
    let mut candidates = Vec::new();
    let mut total_bytes = 0u64;

    if let Some(root) = recordings.filter(|p| p.is_dir() && fs::symlink_metadata(p).is_ok_and(|m| !is_link(&m))) {
        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.flatten() {
                let folder = entry.path();
                let id = folder.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if uuid::Uuid::parse_str(id).map(|u| u.to_string() != id).unwrap_or(true) {
                    continue;
                }
                let Ok(meta) = fs::symlink_metadata(&folder) else { continue; };
                if !meta.is_dir() || is_link(&meta) {
                    continue;
                }
                let bytes = temp_sweep::dir_size_bytes(&folder);
                total_bytes = total_bytes.saturating_add(bytes);
                if !folder.join("completed.json").exists() && !folder.join("cancelled.json").exists() {
                    continue;
                }
                let mut latest = DateTime::<Utc>::MIN_UTC;
                if newest(&folder, &mut latest).is_ok() {
                    candidates.push(QuotaCandidate {
                        bucket: QuotaBucket::Recording,
                        path: folder,
                        bytes,
                        modified: latest,
                    });
                }
            }
        }
    }

    if let Some(root) = screen_root.filter(|p| p.is_dir() && fs::symlink_metadata(p).is_ok_and(|m| !is_link(&m))) {
        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.flatten() {
                let folder = entry.path();
                let id = folder.file_name().and_then(|s| s.to_str()).unwrap_or("").to_owned();
                if uuid::Uuid::parse_str(&id).is_err() {
                    continue;
                }
                let Ok(meta) = fs::symlink_metadata(&folder) else { continue; };
                if !meta.is_dir() || is_link(&meta) {
                    continue;
                }
                let bytes = temp_sweep::dir_size_bytes(&folder);
                total_bytes = total_bytes.saturating_add(bytes);
                let recoverable =
                    folder.join("recovery-error.txt").exists() && crate::capture_finalize::originals(&folder) > 0;
                if recoverable || live_screen.iter().any(|item| item.contains(&id)) {
                    continue;
                }
                let mut latest = DateTime::<Utc>::MIN_UTC;
                if newest(&folder, &mut latest).is_ok() {
                    candidates.push(QuotaCandidate {
                        bucket: QuotaBucket::Screen,
                        path: folder,
                        bytes,
                        modified: latest,
                    });
                }
            }
        }
    }

    if let Some(root) = shared_root.filter(|p| p.is_dir() && fs::symlink_metadata(p).is_ok_and(|m| !is_link(&m))) {
        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.flatten() {
                let folder = entry.path();
                let name = folder.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if name.len() != 16 || !name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                    continue;
                }
                let Ok(meta) = fs::symlink_metadata(&folder) else { continue; };
                if !meta.is_dir() || is_link(&meta) {
                    continue;
                }
                let bytes = temp_sweep::dir_size_bytes(&folder);
                total_bytes = total_bytes.saturating_add(bytes);
                let mut latest = DateTime::<Utc>::MIN_UTC;
                if newest(&folder, &mut latest).is_ok() {
                    candidates.push(QuotaCandidate {
                        bucket: QuotaBucket::Shared,
                        path: folder,
                        bytes,
                        modified: latest,
                    });
                }
            }
        }
    }

    if total_bytes <= quota_bytes {
        return (0, 0, 0, 0);
    }
    candidates.sort_by_key(|c| c.modified);
    let mut rec_removed = 0usize;
    let mut screen_removed = 0usize;
    let mut shared_removed = 0usize;
    let mut freed = 0u64;
    for candidate in candidates {
        if total_bytes <= quota_bytes {
            break;
        }
        if fs::remove_dir_all(&candidate.path).is_ok() {
            total_bytes = total_bytes.saturating_sub(candidate.bytes);
            freed = freed.saturating_add(candidate.bytes);
            match candidate.bucket {
                QuotaBucket::Recording => rec_removed += 1,
                QuotaBucket::Screen => screen_removed += 1,
                QuotaBucket::Shared => shared_removed += 1,
            }
        }
    }
    (rec_removed, screen_removed, shared_removed, freed)
}

fn active_models_dir(settings: &Settings) -> Option<PathBuf> {
    let custom = settings.models_dir.trim();
    if !custom.is_empty() {
        return Some(PathBuf::from(custom));
    }
    crate::profile::database_path()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("models")))
}

pub fn measure_storage(app: &tauri::AppHandle) -> StorageUsage {
    let store = app.state::<Store>();
    let settings: Settings = store.get("settings").unwrap_or_default();
    let recordings = app.state::<Engine>().recorder.root.clone();
    let screen_root = app.path().app_cache_dir().ok().map(|p| p.join("screen-recordings"));
    let shared_root = app.path().video_dir().or_else(|_| app.path().home_dir().map(|home| home.join("Videos"))).ok().map(|p| p.join("Whispera").join("Compartir"));
    let lib_images = app.path().app_data_dir().ok().map(|p| p.join("library-images"));
    let lib_previews = app.path().app_cache_dir().ok().map(|p| p.join("media-previews"));
    let lib_shots = app.path().app_cache_dir().ok().map(|p| p.join("screenshots"));
    let models_dir = active_models_dir(&settings);

    let recordings_bytes = temp_sweep::dir_size_bytes(&recordings);
    let screen_recordings_bytes = screen_root.as_deref().map(temp_sweep::dir_size_bytes).unwrap_or(0);
    let shared_bytes = shared_root.as_deref().map(temp_sweep::dir_size_bytes).unwrap_or(0);
    let library_bytes = lib_images.as_deref().map(temp_sweep::dir_size_bytes).unwrap_or(0)
        .saturating_add(lib_previews.as_deref().map(temp_sweep::dir_size_bytes).unwrap_or(0))
        .saturating_add(lib_shots.as_deref().map(temp_sweep::dir_size_bytes).unwrap_or(0));
    let models_bytes = models_dir.as_deref().map(temp_sweep::dir_size_bytes).unwrap_or(0);
    let custom_models = (!settings.models_dir.trim().is_empty()).then(|| PathBuf::from(settings.models_dir.trim()));
    let temp_bytes = temp_sweep::measure_temp_bytes(app, custom_models.as_deref());
    let total_bytes = recordings_bytes
        .saturating_add(screen_recordings_bytes)
        .saturating_add(shared_bytes)
        .saturating_add(library_bytes)
        .saturating_add(models_bytes)
        .saturating_add(temp_bytes);

    StorageUsage {
        recordings_bytes,
        screen_recordings_bytes,
        shared_bytes,
        library_bytes,
        models_bytes,
        temp_bytes,
        total_bytes,
    }
}

pub fn run_cleanup_pass(app: &tauri::AppHandle, include_fresh_temp: bool) -> Result<CleanSummary, String> {
    let recordings_root = {
        let engine = app.state::<Engine>();
        let root = match engine.gate.try_lock() {
            Ok(_guard) => {
                let idle = !crate::health::busy(&engine.recorder.snapshot().phase)
                    && !engine.processing.load(Ordering::SeqCst);
                idle.then(|| engine.recorder.root.clone())
            }
            Err(_) => None,
        };
        root
    }
    .ok_or_else(|| "Esperá a que termine el dictado o transcripción en curso para limpiar".to_owned())?;

    let store = app.state::<Store>();
    let settings: Settings = store.get("settings").unwrap_or_default();
    let _ = store.prune_events();

    let mut summary = CleanSummary::default();
    let now = Utc::now();

    if let Ok((sessions, history, freed)) = clean_with_policy(
        &store,
        &recordings_root,
        settings.dictation_audio_retention_hours,
        settings.dictation_text_retention_days,
        now,
    ) {
        summary.recordings_removed += sessions;
        summary.history_removed += history;
        summary.freed_bytes = summary.freed_bytes.saturating_add(freed);
    }

    let screen_root = app.path().app_cache_dir().ok().map(|p| p.join("screen-recordings"));
    let shared_root = app.path().video_dir().or_else(|_| app.path().home_dir().map(|home| home.join("Videos"))).ok().map(|p| p.join("Whispera").join("Compartir"));
    let (hours, live) = crate::library::screen_retention(&store).unwrap_or((48, Vec::new()));

    if let Some(root) = &screen_root {
        let before = temp_sweep::dir_size_bytes(root);
        if let Ok(removed) = clean_screen(root, hours, &live, now) {
            summary.screen_removed += removed;
            summary.freed_bytes = summary.freed_bytes.saturating_add(before.saturating_sub(temp_sweep::dir_size_bytes(root)));
        }
    }
    if let Some(root) = &shared_root {
        let before = temp_sweep::dir_size_bytes(root);
        if let Ok(removed) = clean_shared(root, hours, now) {
            summary.shared_removed += removed;
            summary.freed_bytes = summary.freed_bytes.saturating_add(before.saturating_sub(temp_sweep::dir_size_bytes(root)));
        }
    }

    let quota_bytes = u64::from(settings.storage_quota_mb).saturating_mul(1_048_576);
    if quota_bytes > 0 {
        let (qr, qs, qsh, qfreed) = enforce_quota(
            Some(&recordings_root),
            screen_root.as_deref(),
            shared_root.as_deref(),
            &live,
            quota_bytes,
        );
        summary.recordings_removed += qr;
        summary.screen_removed += qs;
        summary.shared_removed += qsh;
        summary.freed_bytes = summary.freed_bytes.saturating_add(qfreed);
    }

    let custom_models = (!settings.models_dir.trim().is_empty()).then(|| PathBuf::from(settings.models_dir.trim()));
    let max_age = if include_fresh_temp {
        std::time::Duration::from_secs(60 * 10)
    } else {
        temp_sweep::LEFTOVER_MAX_AGE
    };
    let temp_report = temp_sweep::sweep_all(app, custom_models.as_deref(), SystemTime::now(), max_age);
    summary.temp_removed = temp_report.removed;
    summary.freed_bytes = summary.freed_bytes.saturating_add(temp_report.freed_bytes);

    let (orphans, orphan_freed) = crate::library::prune_orphans_now(app);
    summary.orphans_removed = orphans;
    summary.freed_bytes = summary.freed_bytes.saturating_add(orphan_freed);

    if summary.recordings_removed
        + summary.history_removed
        + summary.screen_removed
        + summary.shared_removed
        + summary.temp_removed
        + summary.orphans_removed
        > 0
    {
        let mb = summary.freed_bytes as f64 / 1_048_576.0;
        let _ = store.event(&format!(
            "Limpieza: {} audios, {} textos, {} videos, {} compartidos, {} temporales, {} huérfanos ({mb:.1} MB liberados)",
            summary.recordings_removed,
            summary.history_removed,
            summary.screen_removed,
            summary.shared_removed,
            summary.temp_removed,
            summary.orphans_removed
        ));
    }
    Ok(summary)
}

#[tauri::command]
pub async fn storage_usage(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<StorageUsage, String> {
    if window.label() != "main" {
        return Err("El almacenamiento se consulta desde Configuración".into());
    }
    tauri::async_runtime::spawn_blocking(move || measure_storage(&app))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn storage_clean_now(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<CleanSummary, String> {
    if window.label() != "main" {
        return Err("La limpieza manual se ejecuta desde Configuración".into());
    }
    tauri::async_runtime::spawn_blocking(move || run_cleanup_pass(&app, true))
        .await
        .map_err(|e| e.to_string())?
}

pub fn start(app: &tauri::AppHandle) {
    temp_sweep::start(app);
    let _ = app.state::<Store>().event("Retencion automatica interna activa; revision cada hora");
    let app = app.clone();
    std::thread::Builder::new()
        .name("whispera-retention".into())
        .spawn(move || loop {
            let _ = run_cleanup_pass(&app, false);
            std::thread::sleep(std::time::Duration::from_secs(3600));
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    fn screen_session(root: &Path, id: &str, extra: Option<&str>) -> std::path::PathBuf {
        let folder = root.join(id);
        fs::create_dir_all(folder.join("part-0000")).unwrap();
        fs::write(folder.join("video.mp4"), b"video").unwrap();
        if let Some(name) = extra { fs::write(folder.join(name), b"x").unwrap(); }
        folder
    }
    #[test]
    fn screen_retention_removes_only_expired_unused_sessions() {
        let root = std::env::temp_dir().join(format!("whispera-screen-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let [expired, pinned, recovery] = [(); 3].map(|_| uuid::Uuid::new_v4().to_string());
        let expired_dir = screen_session(&root, &expired, None);
        let pinned_dir = screen_session(&root, &pinned, None);
        let recovery_dir = screen_session(&root, &recovery, Some("recovery-error.txt"));
        let foreign = screen_session(&root, "no-uuid", None);
        let live = vec![format!("{{\"pinned\":true,\"paths\":[\"C:/x/{pinned}/video.mp4\"]}}")];
        let later = Utc::now() + Duration::days(3);
        assert_eq!(clean_screen(&root, 48, &live, later).unwrap(), 1);
        assert!(!expired_dir.exists());
        assert!(pinned_dir.exists() && recovery_dir.exists() && foreign.exists());
        // A failure note with no originals left is an ordinary expired session.
        fs::remove_file(recovery_dir.join("video.mp4")).unwrap();
        assert_eq!(clean_screen(&root, 48, &live, later).unwrap(), 1);
        assert!(!recovery_dir.exists());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn screen_retention_keeps_recent_sessions_and_honors_disabled_expiry() {
        let root = std::env::temp_dir().join(format!("whispera-screen-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let folder = screen_session(&root, &id, None);
        assert_eq!(clean_screen(&root, 48, &[], Utc::now()).unwrap(), 0);
        assert_eq!(clean_screen(&root, 0, &[], Utc::now() + Duration::days(30)).unwrap(), 0);
        assert!(folder.exists());
        assert_eq!(clean_screen(&root.join("no-existe"), 48, &[], Utc::now()).unwrap(), 0);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn migration_preserves_restored_history_with_original_dates() {
        let root = std::env::temp_dir().join(format!("whispera-retention-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let store = Store::open(Path::new(":memory:")).unwrap();
        let keep = uuid::Uuid::new_v4().to_string();
        let expire = uuid::Uuid::new_v4().to_string();
        let now = Utc::now();
        for id in [&keep, &expire] {
            store.0.lock().unwrap().execute("INSERT INTO history VALUES(?1,?2,'test')", rusqlite::params![id,(now - Duration::hours(72)).to_rfc3339()]).unwrap();
        }
        store.put("unified_preserved_history", &vec![keep.clone()]).unwrap();
        assert_eq!(clean(&store,&root,now).unwrap(),(0,1));
        assert_eq!(store.history().unwrap()[0].id,keep);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn removes_only_expired_completed_data_and_preserves_settings() {
        let root = std::env::temp_dir().join(format!("whispera-retention-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let store = Store::open(Path::new(":memory:")).unwrap();
        store.put("retention-test", &"keep").unwrap();
        let now = Utc::now() + Duration::days(3);
        let old = now - Duration::days(4);
        let recent = now - Duration::hours(1);
        let ids: Vec<_> = (0..4).map(|_| uuid::Uuid::new_v4().to_string()).collect();
        for (index, id) in ids.iter().enumerate() {
            let timestamp = if index == 2 { recent } else { old };
            store.0.lock().unwrap().execute("INSERT INTO history VALUES(?1,?2,'test')", rusqlite::params![id, timestamp.to_rfc3339()]).unwrap();
            if index == 3 { continue; }
            let folder = root.join(id);
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("session.json"), serde_json::json!({"id": id,"sample_rate":48000,"created_at":timestamp.to_rfc3339()}).to_string()).unwrap();
            fs::write(folder.join("audio.pcm"), b"audio").unwrap();
            if index != 1 { fs::write(folder.join("completed.json"), b"{}").unwrap(); }
        }
        assert_eq!(clean(&store, &root, now).unwrap(), (1, 2));
        assert!(!root.join(&ids[0]).exists());
        assert!(root.join(&ids[1]).exists());
        assert!(root.join(&ids[2]).exists());
        assert_eq!(store.history().unwrap().len(), 2);
        assert_eq!(store.get::<String>("retention-test").unwrap(), "keep");
        assert_eq!(clean(&store, &root, now).unwrap(), (0, 0));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn legacy_dates_and_bad_dates() {
        assert_eq!(date("2026-09-29T21:00:00"), date("2026-09-30T00:00:00Z"));
        assert!(date("not-a-date").is_none());
    }
    #[test]
    fn shared_retention_removes_only_expired_hash_packages() {
        let root = std::env::temp_dir().join(format!("whispera-shared-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let pkg = root.join("0123456789abcdef");
        let foreign = root.join("mis-videos");
        fs::create_dir_all(&pkg).unwrap();
        fs::create_dir_all(&foreign).unwrap();
        fs::write(pkg.join("clip.mp4"), b"mp4").unwrap();
        fs::write(foreign.join("keep.mp4"), b"mp4").unwrap();

        // Recent package and disabled retention keep everything.
        assert_eq!(clean_shared(&root, 48, Utc::now()).unwrap(), 0);
        assert_eq!(clean_shared(&root, 0, Utc::now() + Duration::days(30)).unwrap(), 0);
        assert!(pkg.exists());

        // Uppercase or wrong-length names are never ours (distinct names: Windows is case-insensitive).
        let upper = root.join("FEDCBA9876543210");
        let short = root.join("0123456789abcde");
        fs::create_dir_all(&upper).unwrap();
        fs::create_dir_all(&short).unwrap();

        // Expired hex package is removed; foreign user folder stays untouched.
        let later = Utc::now() + Duration::days(3);
        assert_eq!(clean_shared(&root, 48, later).unwrap(), 1);
        assert!(!pkg.exists());
        assert!(foreign.exists());
        assert!(upper.exists() && short.exists());

        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn old_recording_just_completed_is_preserved() {
        let root = std::env::temp_dir().join(format!("whispera-retention-{}", uuid::Uuid::new_v4()));
        let id = uuid::Uuid::new_v4().to_string();
        let folder = root.join(&id);
        fs::create_dir_all(&folder).unwrap();
        let now = Utc::now();
        fs::write(folder.join("session.json"), serde_json::json!({"id":id,"sample_rate":48000,"created_at":(now-Duration::days(4)).to_rfc3339()}).to_string()).unwrap();
        fs::write(folder.join("completed.json"), b"{}").unwrap();
        let store = Store::open(Path::new(":memory:")).unwrap();
        assert_eq!(clean(&store, &root, now).unwrap(), (0,0));
        assert!(folder.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn two_tier_retention_removes_old_audio_while_keeping_transcript_text() {
        let root = std::env::temp_dir().join(format!("whispera-tier-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let store = Store::open(Path::new(":memory:")).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let created = Utc::now() - Duration::days(5);
        store
            .0
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO history VALUES(?1,?2,'texto conservado')",
                rusqlite::params![id, created.to_rfc3339()],
            )
            .unwrap();
        let folder = root.join(&id);
        fs::create_dir(&folder).unwrap();
        fs::write(
            folder.join("session.json"),
            serde_json::json!({"id": id, "sample_rate": 16000, "created_at": created.to_rfc3339()}).to_string(),
        )
        .unwrap();
        fs::write(folder.join("audio.pcm"), vec![1u8; 8192]).unwrap();
        fs::write(folder.join("completed.json"), b"{}").unwrap();

        // Advance `now` 3 days ahead of file mtime: audio > 48h gets deleted, text < 30 days survives!
        let now = Utc::now() + Duration::days(3);
        let (audio_removed, text_removed, freed) = clean_with_policy(&store, &root, 48, 30, now).unwrap();
        assert_eq!(audio_removed, 1);
        assert_eq!(text_removed, 0);
        assert!(freed >= 8192);
        assert!(!folder.exists());
        assert_eq!(store.history().unwrap().len(), 1);

        // Advance past 30 days: text row now expires too.
        let (_, text_removed_later, _) =
            clean_with_policy(&store, &root, 48, 30, Utc::now() + Duration::days(35)).unwrap();
        assert_eq!(text_removed_later, 1);
        assert!(store.history().unwrap().is_empty());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn disk_quota_prunes_oldest_eligible_sessions_until_under_limit() {
        let root = std::env::temp_dir().join(format!("whispera-quota-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let shared = root.join("Compartir");
        fs::create_dir_all(&shared).unwrap();
        let p1 = shared.join("0000000000000001");
        let p2 = shared.join("0000000000000002");
        fs::create_dir_all(&p1).unwrap();
        fs::write(p1.join("a.mp4"), vec![1u8; 10_000]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(25));
        fs::create_dir_all(&p2).unwrap();
        fs::write(p2.join("b.mp4"), vec![2u8; 10_000]).unwrap();

        let (_, _, removed, freed) = enforce_quota(None, None, Some(&shared), &[], 12_000);
        assert_eq!(removed, 1);
        assert!(freed >= 10_000);
        assert!(!p1.exists());
        assert!(p2.exists());

        let _ = fs::remove_dir_all(root);
    }
}
