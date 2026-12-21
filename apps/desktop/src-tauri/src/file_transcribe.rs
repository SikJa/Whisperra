//! Imported audio and video files of any length, on any engine.
//!
//! The file is decoded once (by path, so MP4s with the index at the end work)
//! to 16 kHz mono PCM in a private temp folder, then cut into parts of at most
//! ten minutes. Ten minutes of 16 kHz WAV is 19.2 MB, under every provider's
//! cap (Codex 24 MB, Claude 20 min, Groq/OpenAI 25 MB). Cuts land in the
//! quietest moment of the last 90 s before the limit; when there is no pause
//! (music, continuous speech) the cut is hard and the next part starts 1.5 s
//! earlier, and the repeated words are removed when the texts are joined.
//!
//! Each part goes to the chosen engine, with one retry on a network hiccup.
//! When that engine cannot take it (size or minute cap, rate limit, missing
//! session) the part goes to the local model if one is installed, else to
//! Groq. A route that failed for a lasting reason is not tried again for the
//! remaining parts. Finished parts are cached, so "Reintentar" resumes.
//! Progress goes to the calling window as `file-transcribe-progress`.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::Emitter;

use crate::storage::{Rule, Settings};

const RATE: usize = 16_000;
const PART_SECONDS: usize = 600;
/// A last part shorter than this is merged into the previous one instead.
const MIN_TAIL_SECONDS: usize = 45;
const SEARCH_SECONDS: usize = 90;
const OVERLAP_SAMPLES: usize = RATE * 3 / 2;
const FRAME: usize = RATE / 50; // 20 ms
const QUIET_FRAMES: usize = 15; // 300 ms
pub const PROGRESS_EVENT: &str = "file-transcribe-progress";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// `decoding`, `transcribing`, `fallback`, `retrying` or `joining`.
    pub stage: &'static str,
    pub part: usize,
    pub total: usize,
    pub provider: String,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Part {
    start: usize,
    end: usize,
    /// Starts before the previous part ended (hard cut without a pause).
    overlaps: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Chosen,
    Local,
    Groq,
}

#[derive(Debug, PartialEq, Eq)]
enum Failure {
    /// Worth one more try on the same route.
    Transient,
    /// This route cannot take this file (cap, quota, credentials): skip it from now on.
    Lasting,
    /// Something about this part; other routes may still work.
    Other,
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn emit(app: &tauri::AppHandle, window: &str, progress: Progress) {
    let _ = app.emit_to(window, PROGRESS_EVENT, progress);
}

fn clock(sample: usize) -> String {
    let seconds = sample / RATE;
    if seconds >= 3600 {
        format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

pub async fn transcribe(
    app: &tauri::AppHandle,
    window: &str,
    ffmpeg: Option<PathBuf>,
    source: PathBuf,
    settings: Settings,
    rules: Vec<Rule>,
) -> Result<String, String> {
    if !source.is_file() {
        return Err("No se pudo abrir el archivo".into());
    }
    let local_ready = crate::local_asr::is_installed(&settings.local_model);
    let chosen_local = settings.transcription_engine == "local";
    if chosen_local && !local_ready && !groq_ready() {
        return Err(format!(
            "Instalá el modelo local {} en Transcripción",
            crate::local_asr::model_name(&settings.local_model)
        ));
    }
    emit(app, window, Progress {
        stage: "decoding",
        part: 0,
        total: 0,
        provider: String::new(),
        message: "Leyendo el audio del archivo".into(),
    });
    let scratch = Scratch(std::env::temp_dir().join(format!("whispera-file-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&scratch.0).map_err(|e| e.to_string())?;
    let pcm_path = scratch.0.join("audio.pcm");
    {
        let (source, pcm_path) = (source.clone(), pcm_path.clone());
        tauri::async_runtime::spawn_blocking(move || decode(ffmpeg.as_deref(), &source, &pcm_path))
            .await
            .map_err(|e| e.to_string())??;
    }
    let samples = (std::fs::metadata(&pcm_path).map_err(|e| e.to_string())?.len() / 2) as usize;
    if samples < RATE / 4 {
        return Err("El archivo no tiene audio que se pueda transcribir".into());
    }
    let parts = {
        let pcm_path = pcm_path.clone();
        tauri::async_runtime::spawn_blocking(move || plan(&pcm_path, samples))
            .await
            .map_err(|e| e.to_string())??
    };
    let cache = cache_dir(&source);
    if let Some(dir) = &cache {
        let _ = std::fs::create_dir_all(dir);
    }
    let total = parts.len();
    let chosen_name = route_name(Route::Chosen, &settings);
    let mut skipped: Vec<Route> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut texts: Vec<String> = Vec::with_capacity(total);
    for (index, part) in parts.iter().enumerate() {
        let number = index + 1;
        let cached = cache
            .as_ref()
            .map(|dir| dir.join(format!("part-{index:04}-{}-{}.txt", part.start, part.end)));
        if let Some(text) = cached.as_ref().and_then(|path| std::fs::read_to_string(path).ok()) {
            texts.push(text);
            continue;
        }
        let wav = {
            let pcm_path = pcm_path.clone();
            let part = *part;
            tauri::async_runtime::spawn_blocking(move || read_part(&pcm_path, part))
                .await
                .map_err(|e| e.to_string())??
        };
        let mut errors: Vec<String> = Vec::new();
        let mut done = None;
        for route in routes(&settings, local_ready) {
            if skipped.contains(&route) {
                continue;
            }
            let provider = route_name(route, &settings);
            let fallback = route != Route::Chosen && !(chosen_local && route == Route::Local);
            emit(app, window, Progress {
                stage: if fallback { "fallback" } else { "transcribing" },
                part: number,
                total,
                provider: provider.clone(),
                message: if fallback {
                    format!("Parte {number} de {total} con {provider} (respaldo)")
                } else {
                    format!("Parte {number} de {total} con {provider}")
                },
            });
            let mut attempt = 0;
            let outcome = loop {
                match run(route, wav.clone(), &settings, &rules).await {
                    Ok(text) => break Ok(text),
                    Err(error) => {
                        let kind = classify(&error);
                        if kind == Failure::Transient && attempt == 0 {
                            attempt += 1;
                            emit(app, window, Progress {
                                stage: "retrying",
                                part: number,
                                total,
                                provider: provider.clone(),
                                message: format!("Reintentando la parte {number} con {provider}"),
                            });
                            tokio::time::sleep(Duration::from_secs(2)).await;
                            continue;
                        }
                        break Err((kind, error));
                    }
                }
            };
            match outcome {
                Ok(text) => {
                    if fallback {
                        let note = format!("{provider} transcribió lo que {chosen_name} no pudo");
                        if !notes.contains(&note) {
                            notes.push(note);
                        }
                    }
                    done = Some(text);
                    break;
                }
                Err((kind, error)) => {
                    if kind == Failure::Lasting {
                        skipped.push(route);
                    }
                    errors.push(format!("{provider}: {}", short_error(&error)));
                }
            }
        }
        let Some(text) = done else {
            let ready = if index == 0 {
                String::new()
            } else {
                format!(" Las partes 1 a {index} quedaron listas y no se vuelven a enviar al reintentar.")
            };
            let tried = if errors.is_empty() {
                "No hay otro motor disponible: instalá un modelo local o cargá una clave de Groq para tener respaldo.".to_owned()
            } else {
                errors.join(" · ")
            };
            return Err(format!(
                "No se pudo transcribir la parte {number} de {total} ({}–{}). {tried}.{ready}",
                clock(part.start),
                clock(part.end)
            ));
        };
        if let Some(path) = &cached {
            let _ = std::fs::write(path, &text);
        }
        texts.push(text);
    }
    emit(app, window, Progress {
        stage: "joining",
        part: total,
        total,
        provider: String::new(),
        message: "Uniendo las partes".into(),
    });
    let joined = join(&parts, &texts);
    let text = crate::groq::corrections(&joined, &rules);
    if text.trim().is_empty() {
        return Err("No se detectó voz en el archivo".into());
    }
    if let Some(dir) = &cache {
        let _ = std::fs::remove_dir_all(dir);
    }
    if !notes.is_empty() {
        use tauri::Manager;
        let _ = app
            .state::<crate::storage::Store>()
            .event(&format!("Archivo transcrito: {}", notes.join("; ")));
    }
    Ok(text)
}

fn groq_ready() -> bool {
    crate::stt_providers::has_key(crate::stt_providers::DEFAULT_GROQ_ID)
}

fn chosen_is_groq(settings: &Settings) -> bool {
    settings.transcription_engine != "local"
        && crate::stt_providers::active_profile(settings).id == crate::stt_providers::DEFAULT_GROQ_ID
}

/// The order in which a part is tried.
fn routes(settings: &Settings, local_ready: bool) -> Vec<Route> {
    let mut out = Vec::new();
    if settings.transcription_engine == "local" {
        if local_ready {
            out.push(Route::Local);
        }
    } else {
        out.push(Route::Chosen);
        if local_ready {
            out.push(Route::Local);
        }
    }
    if !chosen_is_groq(settings) && groq_ready() {
        out.push(Route::Groq);
    }
    out
}

fn route_name(route: Route, settings: &Settings) -> String {
    match route {
        Route::Chosen if settings.transcription_engine == "local" => "el modelo local".into(),
        Route::Chosen => crate::stt_providers::active_profile(settings).name,
        Route::Local => "el modelo local".into(),
        Route::Groq => "Groq".into(),
    }
}

async fn run(route: Route, wav: Vec<u8>, settings: &Settings, rules: &[Rule]) -> Result<String, String> {
    match route {
        Route::Chosen if settings.transcription_engine != "local" => {
            crate::groq::transcribe_raw_wav_bytes(wav, settings, rules).await
        }
        Route::Chosen | Route::Local => {
            let mut local = settings.clone();
            local.transcription_engine = "local".into();
            let owned = rules.to_vec();
            tauri::async_runtime::spawn_blocking(move || crate::local_asr::transcribe_bytes(&wav, &local, &owned))
                .await
                .map_err(|e| e.to_string())?
        }
        Route::Groq => {
            let mut groq = settings.clone();
            groq.transcription_engine = "groq".into();
            groq.active_stt_profile = crate::stt_providers::DEFAULT_GROQ_ID.into();
            crate::groq::transcribe_raw_wav_bytes(wav, &groq, rules).await
        }
    }
}

fn classify(error: &str) -> Failure {
    let lower = error.to_lowercase();
    let lasting = [
        "demasiado largo",
        "supera el tamaño",
        "24 mb",
        "máximo",
        "límite de uso",
        "llegaron al límite",
        "cuota",
        "quota",
        "clave",
        "sesión",
        "configura",
        "instalá",
        "inicia sesión",
        "iniciá sesión",
        "no está instalado",
        "http 401",
        "http 403",
        "http 413",
        "http 429",
    ];
    if lasting.iter().any(|needle| lower.contains(needle)) {
        return Failure::Lasting;
    }
    let transient = [
        "conectar",
        "conexión",
        "tiempo de espera",
        "no está disponible",
        "http 5",
        "se cortó",
        "no se pudo leer la respuesta",
    ];
    if transient.iter().any(|needle| lower.contains(needle)) {
        return Failure::Transient;
    }
    Failure::Other
}

fn short_error(error: &str) -> String {
    let trimmed = error
        .trim()
        .trim_start_matches("No se pudo transcribir: ")
        .trim_end_matches(" El audio original sigue disponible para reintentar.")
        .trim_end_matches('.');
    trimmed.chars().take(160).collect()
}

/// Decodes the first audio stream to raw 16 kHz mono s16le at `out`.
fn decode(ffmpeg: Option<&Path>, source: &Path, out: &Path) -> Result<(), String> {
    let Some(binary) = ffmpeg else {
        let is_wav = source.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("wav"));
        if !is_wav {
            return Err("Falta FFmpeg para leer este archivo".into());
        }
        let bytes = std::fs::read(source).map_err(|_| "No se pudo abrir el archivo")?;
        let pcm = crate::local_asr::wav_to_pcm16_16k(&bytes)?;
        return std::fs::write(out, pcm).map_err(|e| e.to_string());
    };
    // By path, never through a pipe: MP4/MOV with the index at the end need to seek.
    let output = crate::screen::command(binary)
        .args(["-nostdin", "-hide_banner", "-v", "error", "-protocol_whitelist", "file", "-i"])
        .arg(source)
        .args(["-map", "0:a:0", "-vn", "-sn", "-dn", "-ac", "1", "-ar", "16000", "-f", "s16le", "-y"])
        .arg(out)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output()
        .map_err(|_| "No se pudo iniciar FFmpeg para leer el archivo".to_owned())?;
    if output.status.success() && out.is_file() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).to_lowercase();
    Err(if stderr.contains("matches no streams") || stderr.contains("does not contain any stream") {
        "El archivo no tiene una pista de audio".into()
    } else if stderr.contains("invalid data") || stderr.contains("moov atom not found") {
        "El archivo está dañado o incompleto y no se pudo leer su audio".into()
    } else {
        "No se pudo leer el audio de ese archivo".into()
    })
}

fn read_samples(path: &Path, start: usize, end: usize) -> Result<Vec<u8>, String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    file.seek(SeekFrom::Start((start * 2) as u64)).map_err(|e| e.to_string())?;
    let mut bytes = vec![0u8; (end - start) * 2];
    file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}

fn read_part(path: &Path, part: Part) -> Result<Vec<u8>, String> {
    Ok(crate::audio::encode_pcm16_mono_wav(RATE as u32, &read_samples(path, part.start, part.end)?))
}

/// The quietest 300 ms in `pcm` (samples), if it is quiet enough to be a pause.
fn quietest(pcm: &[i16]) -> Option<usize> {
    let frames: Vec<f32> = pcm
        .chunks_exact(FRAME)
        .map(|frame| {
            let energy = frame.iter().map(|s| f32::from(*s).powi(2)).sum::<f32>() / FRAME as f32;
            10.0 * (energy / (32768.0f32 * 32768.0) + 1e-10).log10()
        })
        .collect();
    if frames.len() < QUIET_FRAMES * 2 {
        return None;
    }
    let mut sorted = frames.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = sorted[sorted.len() / 2];
    let mut best = (f32::INFINITY, 0usize);
    let mut sum: f32 = frames[..QUIET_FRAMES].iter().sum();
    for i in QUIET_FRAMES..=frames.len() {
        let mean = sum / QUIET_FRAMES as f32;
        // Prefer later pauses on ties so parts stay close to the limit.
        if mean <= best.0 {
            best = (mean, i - QUIET_FRAMES);
        }
        if i < frames.len() {
            sum += frames[i] - frames[i - QUIET_FRAMES];
        }
    }
    let (level, first) = best;
    (level < -45.0 || level < median - 12.0).then_some((first + QUIET_FRAMES / 2) * FRAME)
}

fn plan(path: &Path, samples: usize) -> Result<Vec<Part>, String> {
    let limit = PART_SECONDS * RATE;
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut overlaps = false;
    while start < samples {
        if samples - start <= limit + MIN_TAIL_SECONDS * RATE {
            // A short tail rides along (at most 10:45, still under every cap).
            parts.push(Part { start, end: samples, overlaps });
            break;
        }
        let window_start = start + limit - SEARCH_SECONDS * RATE;
        let window_end = start + limit;
        let bytes = read_samples(path, window_start, window_end)?;
        let pcm: Vec<i16> = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        match quietest(&pcm) {
            Some(offset) => {
                let end = window_start + offset;
                parts.push(Part { start, end, overlaps });
                start = end;
                overlaps = false;
            }
            None => {
                parts.push(Part { start, end: window_end, overlaps });
                start = window_end - OVERLAP_SAMPLES;
                overlaps = true;
            }
        }
    }
    Ok(parts)
}

fn normalized(word: &str) -> String {
    word.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// `next` without the words it repeats from the end of `previous`.
fn trim_overlap(previous: &str, next: &str) -> String {
    let before: Vec<String> = previous.split_whitespace().map(normalized).collect();
    let words: Vec<&str> = next.split_whitespace().collect();
    let after: Vec<String> = words.iter().map(|w| normalized(w)).collect();
    // The overlap may begin mid-word: also try skipping the first word of `next`.
    for skip in 0..=1usize.min(after.len()) {
        let max = 12.min(before.len()).min(after.len().saturating_sub(skip));
        for k in (1..=max).rev() {
            let tail = &before[before.len() - k..];
            let head = &after[skip..skip + k];
            let letters: usize = head.iter().map(String::len).sum();
            if tail == head && (k >= 2 || letters >= 5) && head.iter().all(|w| !w.is_empty()) {
                return words[skip + k..].join(" ");
            }
        }
    }
    next.trim().to_owned()
}

fn join(parts: &[Part], texts: &[String]) -> String {
    let mut out = String::new();
    for (part, text) in parts.iter().zip(texts) {
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        if out.is_empty() {
            out.push_str(text);
        } else if part.overlaps {
            let rest = trim_overlap(&out, text);
            if !rest.is_empty() {
                out.push(' ');
                out.push_str(&rest);
            }
        } else {
            out.push_str("\n\n");
            out.push_str(text);
        }
    }
    out
}

/// Finished parts of a file, kept until it is fully transcribed.
fn cache_dir(source: &Path) -> Option<PathBuf> {
    let meta = std::fs::metadata(source).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis());
    let mut hasher = Sha256::new();
    hasher.update(source.to_string_lossy().as_bytes());
    hasher.update(meta.len().to_le_bytes());
    hasher.update(modified.to_le_bytes());
    hasher.update((PART_SECONDS as u64).to_le_bytes());
    let digest = hasher.finalize();
    let name: String = digest[..10].iter().map(|b| format!("{b:02x}")).collect();
    let root = std::env::temp_dir().join("whispera-file-parts");
    sweep(&root);
    Some(root.join(name))
}

/// Forgets cached parts of files nobody retried within a week.
fn sweep(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let week = Duration::from_secs(7 * 24 * 3600);
    for entry in entries.flatten() {
        let stale = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > week);
        if stale {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(seconds: f32, amplitude: f32) -> Vec<i16> {
        (0..(seconds * RATE as f32) as usize)
            .map(|i| ((i as f32 * 0.07).sin() * amplitude * 32767.0) as i16)
            .collect()
    }

    #[test]
    fn a_pause_is_found_and_continuous_sound_is_not() {
        let mut pcm = tone(40.0, 0.3);
        let pause_at = pcm.len();
        pcm.extend(std::iter::repeat(0i16).take(RATE));
        pcm.extend(tone(40.0, 0.3));
        let cut = quietest(&pcm).expect("a one second silence is a pause");
        assert!(cut >= pause_at && cut <= pause_at + RATE, "{cut} vs {pause_at}");
        assert_eq!(quietest(&tone(60.0, 0.3)), None);
    }

    #[test]
    fn long_files_split_under_the_caps_and_short_tails_ride_along() {
        let dir = std::env::temp_dir().join(format!("whispera-plan-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.pcm");
        // 25 minutes of continuous tone: hard cuts with overlap.
        let minute: Vec<u8> = tone(60.0, 0.3).iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut bytes = Vec::new();
        for _ in 0..25 {
            bytes.extend_from_slice(&minute);
        }
        std::fs::write(&path, &bytes).unwrap();
        let samples = bytes.len() / 2;
        let parts = plan(&path, samples).unwrap();
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| p.end - p.start <= (PART_SECONDS + MIN_TAIL_SECONDS) * RATE));
        assert!(parts[1].overlaps && parts[1].start == parts[0].end - OVERLAP_SAMPLES);
        assert_eq!(parts.last().unwrap().end, samples);
        // 10 min 30 s: a single part.
        std::fs::write(&path, &bytes[..(630 * RATE * 2)]).unwrap();
        assert_eq!(plan(&path, 630 * RATE).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overlapping_words_are_joined_once() {
        assert_eq!(trim_overlap("y entonces fuimos al mercado", "al mercado a comprar pan"), "a comprar pan");
        assert_eq!(trim_overlap("hablamos del presupuesto", "puesto anual del equipo"), "puesto anual del equipo");
        assert_eq!(trim_overlap("cerramos el trimestre", "mestre, el trimestre siguiente"), "siguiente");
        let parts = [
            Part { start: 0, end: 10, overlaps: false },
            Part { start: 8, end: 20, overlaps: true },
            Part { start: 20, end: 30, overlaps: false },
        ];
        let texts = ["uno dos tres cuatro".to_owned(), "tres cuatro cinco".to_owned(), "seis".to_owned()];
        assert_eq!(join(&parts, &texts), "uno dos tres cuatro cinco\n\nseis");
    }

    #[test]
    fn failures_are_classified() {
        assert_eq!(classify("El audio es demasiado largo para Codex (máximo 24 MB en WAV)."), Failure::Lasting);
        assert_eq!(classify("No se pudo transcribir: se alcanzó el límite de uso de Groq. Esperá unos minutos."), Failure::Lasting);
        assert_eq!(classify("Tiempo de espera agotado al conectar con Groq."), Failure::Transient);
        assert_eq!(classify("No se pudo transcribir: Groq no está disponible ahora (HTTP 503)."), Failure::Transient);
        assert_eq!(classify("algo raro"), Failure::Other);
    }
}
