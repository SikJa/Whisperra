use serde::{Deserialize, Serialize};
use std::{fs, io::{Read, Write}, path::Path, time::Duration};

// Encoding a long recording is not an interactive operation: budget for its
// duration, while retaining a finite bound for a stuck encoder.
pub fn budget(seconds: f64) -> Duration {
    let seconds = if seconds.is_finite() { seconds.max(0.) } else { 0. };
    Duration::from_secs((seconds * 2. + 300.).clamp(900., 7200.).ceil() as u64)
}

#[derive(Serialize, Deserialize)]
pub struct Microphone {
    pub rate: u32,
    pub channels: u16,
}

#[derive(Serialize)]
pub struct PendingVideo {
    pub id: String,
    pub error: String,
    /// Size of the originals a recovery can still use.
    pub bytes: u64,
    /// Unix seconds of the failure note.
    pub modified: u64,
}

/// Bytes of video and audio left in a session (its parts included). Logs, format
/// notes and the failure note alone leave nothing to rebuild a video from.
pub fn originals(session: &Path) -> u64 {
    fn scan(directory: &Path, depth: u8) -> u64 {
        let Ok(entries) = fs::read_dir(directory) else { return 0; };
        entries.filter_map(Result::ok).map(|entry| {
            let path = entry.path();
            match entry.metadata() {
                Ok(metadata) if metadata.is_dir() && depth > 0 => scan(&path, depth - 1),
                Ok(metadata) if metadata.is_file() && path.extension().and_then(|e| e.to_str())
                    .is_some_and(|e| ["mkv", "mp4", "pcm", "wav"].contains(&e.to_ascii_lowercase().as_str())) => metadata.len(),
                _ => 0,
            }
        }).sum()
    }
    scan(session, 1)
}

/// What failed, without the folder paths older notes embedded in their text.
fn reason(note: &str) -> String {
    let line = note.lines().next().unwrap_or("").trim();
    let line = line.split(" Recuperacion:").next().unwrap_or(line);
    let line = line.split(" Revisa ").next().unwrap_or(line);
    line.trim().trim_end_matches('.').to_owned()
}

pub fn pending(root: &Path) -> Result<Vec<PendingVideo>, String> {
    if !root.exists() { return Ok(Vec::new()); }
    let mut entries = Vec::new();
    for entry in fs::read_dir(root).map_err(|e| e.to_string())?.filter_map(Result::ok) {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) { continue; }
        let id = entry.file_name().to_string_lossy().into_owned();
        if uuid::Uuid::parse_str(&id).is_err() { continue; }
        let note = entry.path().join("recovery-error.txt");
        let Ok(error) = fs::read_to_string(&note) else { continue; };
        let bytes = originals(&entry.path());
        // Nothing to recover: retention removes the folder, the list never shows it.
        if bytes == 0 { continue; }
        let modified = fs::metadata(&note).and_then(|m| m.modified()).ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |elapsed| elapsed.as_secs());
        entries.push(PendingVideo { id, error: reason(&error), bytes, modified });
    }
    entries.sort_by(|a, b| b.modified.cmp(&a.modified));
    Ok(entries)
}

/// Deletes a failed session the user no longer wants to recover.
pub fn discard(root: &Path, id: &str) -> Result<(), String> {
    uuid::Uuid::parse_str(id).map_err(|_| "Identificador invalido")?;
    let folder = root.join(id);
    if !folder.join("recovery-error.txt").is_file() { return Err("Recuperacion no disponible".into()); }
    let metadata = fs::symlink_metadata(&folder).map_err(|e| e.to_string())?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() { return Err("Sesion de video inesperada".into()); }
    let canonical_root = root.canonicalize().map_err(|e| e.to_string())?;
    if folder.canonicalize().map_err(|e| e.to_string())?.parent() != Some(canonical_root.as_path()) {
        return Err("Sesion de video fuera de la carpeta esperada".into());
    }
    fs::remove_dir_all(&folder).map_err(|e| e.to_string())
}

#[cfg(test)]
pub fn remember_microphone(part: &Path, rate: u32, channels: u16) -> Result<(), String> {
    remember_format(part, "microphone", rate, channels)
}

// Raw PCM has no header: each track records its format so a failed part can be muxed later.
pub fn remember_format(part: &Path, track: &str, rate: u32, channels: u16) -> Result<(), String> {
    let bytes = serde_json::to_vec(&Microphone { rate, channels }).map_err(|e| e.to_string())?;
    fs::write(part.join(format!("{track}-format.json")), bytes).map_err(|e| e.to_string())
}

// Sessions recorded before system formats were stored fall back to the microphone's, then 48 kHz stereo.
pub fn track_format(part: &Path, track: &str) -> (u32, u16) {
    [track, "microphone"].iter()
        .filter_map(|name| fs::read(part.join(format!("{name}-format.json"))).ok())
        .filter_map(|bytes| serde_json::from_slice::<Microphone>(&bytes).ok())
        .find(|format| format.rate > 0 && format.channels > 0 && format.channels <= 32)
        .map_or((48000, 2), |format| (format.rate, format.channels))
}

// Part directories in recording order.
pub fn parts(session: &Path) -> Result<Vec<std::path::PathBuf>, String> {
    let mut parts: Vec<_> = fs::read_dir(session).map_err(|e| e.to_string())?
        .filter_map(Result::ok).map(|e| e.path())
        .filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("part-")))
        .collect();
    parts.sort();
    Ok(parts)
}

// Preserve a voice-recovery session, independently of whether MP4 muxing works.
// The manifest is published last, so the recovery UI never sees half a copy.
pub fn preserve_microphone(session: &Path, recordings: &Path) -> Result<Option<String>, String> {
    let id = session.file_name().and_then(|n| n.to_str()).ok_or("Sesion sin identificador")?;
    uuid::Uuid::parse_str(id).map_err(|e| e.to_string())?;
    let destination = recordings.join(id);
    if destination.join("session.json").is_file() { return Ok(Some(id.into())); }
    let mut parts: Vec<_> = fs::read_dir(session).map_err(|e| e.to_string())?
        .filter_map(Result::ok).map(|e| e.path())
        .filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("part-")))
        .collect();
    parts.sort();
    if !parts.iter().any(|p| p.join("microphone.pcm").is_file()) { return Ok(None); }
    fs::create_dir_all(&destination).map_err(|e| e.to_string())?;
    let temporary = destination.join(format!("recovery-{}.partial", uuid::Uuid::new_v4()));
    let result = (|| -> Result<(), String> {
        let mut output = fs::File::create(&temporary).map_err(|e| e.to_string())?;
        let mut rate = None;
        for part in parts {
            let pcm = part.join("microphone.pcm");
            if !pcm.is_file() { return Err("Falta una pista de microfono; originales conservados".into()); }
            let format: Microphone = serde_json::from_slice(&fs::read(part.join("microphone-format.json")).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
            if format.rate == 0 || format.channels == 0 || format.channels > 32 { return Err("Formato de microfono invalido".into()); }
            if rate.is_some_and(|r| r != format.rate) { return Err("Cambio de frecuencia entre segmentos; originales conservados".into()); }
            rate = Some(format.rate);
            let mut input = fs::File::open(pcm).map_err(|e| e.to_string())?;
            let frame_size = usize::from(format.channels) * 2;
            if input.metadata().map_err(|e| e.to_string())?.len() % frame_size as u64 != 0 {
                return Err("Pista incompleta; originales conservados".into());
            }
            let mut frame = vec![0; frame_size];
            let mut input = std::io::BufReader::new(&mut input);
            let mut writer = std::io::BufWriter::new(&mut output);
            loop {
                match input.read_exact(&mut frame) {
                    Ok(()) => {
                        let sum: i32 = frame.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]]) as i32).sum();
                        writer.write_all(&((sum / i32::from(format.channels)) as i16).to_le_bytes()).map_err(|e| e.to_string())?;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                    Err(e) => return Err(e.to_string()),
                }
            }
            writer.flush().map_err(|e| e.to_string())?;
        }
        output.sync_all().map_err(|e| e.to_string())?;
        if output.metadata().map_err(|e| e.to_string())?.len() == 0 { return Err("Microfono vacio; originales conservados".into()); }
        drop(output);
        let target = destination.join("audio.pcm");
        if target.exists() { return Err("Ya existe audio recuperado; no se reemplazo".into()); }
        fs::rename(&temporary, target).map_err(|e| e.to_string())?;
        let manifest = crate::audio::Manifest { id: id.into(), sample_rate: rate.ok_or("Sin pistas")?, created_at: chrono::Utc::now().to_rfc3339() };
        fs::write(destination.join("session.json"), serde_json::to_vec(&manifest).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(&temporary); }
    result.map(|_| Some(id.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_video_gets_duration_aware_budget() {
        assert_eq!(budget(30.).as_secs(), 900);
        assert_eq!(budget(767.).as_secs(), 1834);
        assert_eq!(budget(3600.).as_secs(), 7200);
        assert_eq!(budget(f64::NAN).as_secs(), 900);
    }
    #[test]
    fn failed_video_becomes_recoverable_voice_without_touching_originals() {
        let root = std::env::temp_dir().join(format!("whispera-finalize-{}", uuid::Uuid::new_v4()));
        let id = uuid::Uuid::new_v4().to_string();
        let session = root.join(&id);
        let part = session.join("part-0000");
        fs::create_dir_all(&part).unwrap();
        remember_microphone(&part, 48000, 2).unwrap();
        let samples: Vec<u8> = [1000i16, 3000, -2000, 0].into_iter().flat_map(i16::to_le_bytes).collect();
        fs::write(part.join("microphone.pcm"), &samples).unwrap();
        let recordings = root.join("recordings");
        assert_eq!(preserve_microphone(&session, &recordings).unwrap(), Some(id.clone()));
        let audio = fs::read(recordings.join(&id).join("audio.pcm")).unwrap();
        assert_eq!(audio, [2000i16, -1000].into_iter().flat_map(i16::to_le_bytes).collect::<Vec<_>>());
        assert_eq!(crate::audio::recoveries(&recordings).unwrap().len(), 1);
        assert_eq!(fs::read(part.join("microphone.pcm")).unwrap(), samples);
        preserve_microphone(&session, &recordings).unwrap();
        assert_eq!(fs::read(recordings.join(&id).join("audio.pcm")).unwrap(), audio);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn invalid_audio_never_publishes_incomplete_recovery() {
        let root = std::env::temp_dir().join(format!("whispera-finalize-{}", uuid::Uuid::new_v4()));
        let id = uuid::Uuid::new_v4().to_string();
        let session = root.join(&id);
        let part = session.join("part-0000");
        fs::create_dir_all(&part).unwrap();
        remember_microphone(&part, 48000, 2).unwrap();
        fs::write(part.join("microphone.pcm"), [1, 2, 3]).unwrap();
        let recordings = root.join("recordings");
        assert!(preserve_microphone(&session, &recordings).is_err());
        assert!(!recordings.join(&id).join("session.json").exists());
        assert_eq!(fs::read(part.join("microphone.pcm")).unwrap(), vec![1, 2, 3]);
        fs::write(session.join("recovery-error.txt"), "Encoder timeout").unwrap();
        assert_eq!(pending(&root).unwrap()[0].id, id);
        assert_eq!(pending(&root).unwrap()[0].error, "Encoder timeout");
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn sessions_without_originals_are_not_pending_and_notes_hide_paths() {
        let root = std::env::temp_dir().join(format!("whispera-finalize-{}", uuid::Uuid::new_v4()));
        let empty = root.join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(&empty).unwrap();
        fs::write(empty.join("recovery-error.txt"), "El audio no pudo escribirse a tiempo").unwrap();
        fs::write(empty.join("capture.log"), "log").unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let kept = root.join(&id);
        fs::create_dir_all(kept.join("part-0000")).unwrap();
        fs::write(kept.join("part-0000").join("video.mkv"), [0u8; 10]).unwrap();
        fs::write(kept.join("recovery-error.txt"),
            format!("El audio no pudo escribirse a tiempo. Recuperacion: {}\nOriginales en {}", kept.display(), kept.display())).unwrap();
        let listed = pending(&root).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].id.as_str(), listed[0].bytes), (id.as_str(), 10));
        assert_eq!(listed[0].error, "El audio no pudo escribirse a tiempo");
        assert_eq!(reason("No se pudo capturar la pantalla. Revisa C:\\x\\capture.log"), "No se pudo capturar la pantalla");
        assert!(discard(&root, "../outside").is_err());
        assert!(discard(&root, &uuid::Uuid::new_v4().to_string()).is_err());
        discard(&root, &id).unwrap();
        assert!(!kept.exists() && pending(&root).unwrap().is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}
