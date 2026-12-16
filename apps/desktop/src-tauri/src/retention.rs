//! Native 48-hour retention, independent of Codex or Python.
use crate::{audio::Manifest, engine::Engine, storage::Store};
use chrono::{DateTime, Duration, FixedOffset, NaiveDateTime, TimeZone, Utc};
use std::{collections::HashMap, fs, path::Path, sync::atomic::Ordering};
use tauri::Manager;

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

pub fn clean(store: &Store, recordings: &Path, now: DateTime<Utc>) -> Result<(usize, usize), String> {
    if is_link(&fs::symlink_metadata(recordings).map_err(|e| e.to_string())?) {
        return Err("Enlace inesperado en recordings".into());
    }
    let cutoff = now - Duration::hours(48);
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
        if newest(&folder, &mut latest).is_err() || latest >= cutoff { continue; }
        if folder.canonicalize().map_err(|e| e.to_string())?.parent() != Some(canonical_root.as_path()) { return Err("Grabacion fuera de la carpeta esperada".into()); }
        fs::remove_dir_all(&folder).map_err(|e| e.to_string())?;
        removed += 1;
    }
    let expired_history: Vec<String> = dates
        .into_iter()
        .filter(|(id, timestamp)| {
            !preserved.contains(id)
                && uuid::Uuid::parse_str(id).is_ok()
                && !recordings.join(id).exists()
                && timestamp.map(|d| d < cutoff).unwrap_or(false)
        })
        .map(|(id, _)| id)
        .collect();
    let mut history_removed = 0;
    if !expired_history.is_empty() {
        let conn = store.0.lock().map_err(|_| "Base de datos ocupada")?;
        let mut stmt = conn.prepare("DELETE FROM history WHERE id=?1").map_err(|e| e.to_string())?;
        for id in &expired_history {
            history_removed += stmt.execute([id]).map_err(|e| e.to_string())?;
        }
    }
    Ok((removed, history_removed))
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

pub fn start(app: &tauri::AppHandle) {
    let _ = app.state::<Store>().event("Retencion automatica interna: 48 horas; revision cada hora");
    let app = app.clone();
    std::thread::Builder::new()
        .name("whispera-retention".into())
        .spawn(move || loop {
            // Check busy state briefly and release `engine.gate` BEFORE any disk I/O
            // so hourly retention never blocks dictation start. `clean` only removes
            // finished recordings older than 48 hours and never touches active takes.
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
            };
            if let Some(root_recordings) = recordings_root {
                let store = app.state::<Store>();
                let _ = store.prune_events();
                match clean(&store, &root_recordings, Utc::now()) {
                    Ok((sessions, history)) if sessions + history > 0 => { let _ = store.event(&format!("Retencion 48h: {sessions} sesiones y {history} transcripciones eliminadas")); }
                    Err(error) => { let _ = store.event(&format!("Retencion 48h no completada: {error}")); }
                    _ => {}
                }
                if let Ok(root) = app.path().app_cache_dir().map(|path| path.join("screen-recordings")) {
                    match crate::library::screen_retention(&store) {
                        Ok((hours, live)) => {
                            match clean_screen(&root, hours, &live, Utc::now()) {
                                Ok(sessions) if sessions > 0 => { let _ = store.event(&format!("Retencion de video: {sessions} sesiones eliminadas")); }
                                Err(error) => { let _ = store.event(&format!("Retencion de video no completada: {error}")); }
                                _ => {}
                            }
                            if let Ok(shared_root) = app.path().video_dir().map(|path| path.join("Whispera").join("Compartir")) {
                                match clean_shared(&shared_root, hours, Utc::now()) {
                                    Ok(packages) if packages > 0 => { let _ = store.event(&format!("Retencion de Compartir: {packages} paquetes eliminados")); }
                                    Err(error) => { let _ = store.event(&format!("Retencion de Compartir no completada: {error}")); }
                                    _ => {}
                                }
                            }
                        }
                        Err(error) => { let _ = store.event(&format!("Retencion de video no completada: {error}")); }
                    }
                }
            }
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
}
