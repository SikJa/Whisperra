//! Pure-Rust CPU local ASR backend powered by Telegram's TinyASR (`dkaraush/tinyasr`).
//!
//! Runs multi-threaded SIMD inference (AVX2/FMA on x86-64, NEON on ARM) with zero GPU/VRAM
//! usage (~54–85 MB private RAM), built-in Silero VAD, native dictionary hotword biasing
//! (`set_context_phrases`), optional automatic language detection (`tinylid`), automatic
//! paragraph formatting (`tinypar`), and real-time live streaming (`tinyasr::Session`).

use crate::storage::{Rule, Settings};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tinyasr::{Event, Models, Options, Session, Transcription, Word};

pub const TINYASR_REPO: &str = "TelegramMessenger/TinyASR";
pub const TINYASR_REV: &str = "0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239";
pub const TINYASR_SUBDIR: &str = "tinyasr";

pub const PACK_EN_ES_IT_PT_ID: &str = "tinyasr-en-es-it-pt";

#[derive(Clone, Copy)]
pub struct GzAsset {
    /// Local uncompressed file name.
    pub file: &'static str,
    /// Relative path inside `TelegramMessenger/TinyASR`.
    pub remote_gz_path: &'static str,
    /// Expected compressed `.gz` size in bytes.
    pub gz_bytes: u64,
    /// Expected SHA-256 of the compressed `.gz` stream.
    pub gz_sha256: &'static str,
    /// Expected decompressed size in bytes.
    pub raw_bytes: u64,
    /// Expected SHA-256 of the decompressed file.
    pub raw_sha256: &'static str,
}

pub const ASSET_EN_ES_IT_PT: GzAsset = GzAsset {
    file: "en-es-it-pt.tzf",
    remote_gz_path: "models/en-es-it-pt.tzf.gz",
    gz_bytes: 32_201_841,
    gz_sha256: "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20",
    raw_bytes: 36_923_569,
    raw_sha256: "93d31b5893148bc52012611ad0075fd84d1b51eee5b32bac8fca39fa1c8afdf3",
};

pub const ASSET_SILERO_VAD: GzAsset = GzAsset {
    file: "silero_vad.onnx",
    remote_gz_path: "models/silero_vad.onnx.gz",
    gz_bytes: 1_936_861,
    gz_sha256: "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13",
    raw_bytes: 2_204_103,
    raw_sha256: "f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31",
};

pub const ASSET_TINYLID: GzAsset = GzAsset {
    file: "tinylid.bin",
    remote_gz_path: "models/tinylid.bin.gz",
    gz_bytes: 3_877_996,
    gz_sha256: "40237963d6012b31ac8a62a3efe887f0a1a1a07ed6dd99bf0b3e48b739029876",
    raw_bytes: 4_443_098,
    raw_sha256: "fd4535843d26625a3267b5ca269e145007c62188da718672930bb409653e64bc",
};

pub const ASSET_TINYPAR: GzAsset = GzAsset {
    file: "tinypar.tpar",
    remote_gz_path: "models/tinypar.tpar.gz",
    gz_bytes: 714_826,
    gz_sha256: "cc84c450dd4e4fd84932e09f1e4154cced22ce2026a2e949d26ceeca072a4d50",
    raw_bytes: 809_036,
    raw_sha256: "0a1d94dd4580a67ba3a38946ff66681e2640bf02e411604410a12b6103896ac9",
};

pub const COMPANIONS: &[GzAsset] = &[ASSET_SILERO_VAD, ASSET_TINYLID, ASSET_TINYPAR];

pub fn pack_asset(id: &str) -> Option<&'static GzAsset> {
    match id {
        PACK_EN_ES_IT_PT_ID => Some(&ASSET_EN_ES_IT_PT),
        _ => None,
    }
}

pub fn tinyasr_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| (n.get() / 2).clamp(2, 6))
        .unwrap_or(4)
}

fn asset_ready(path: &Path, asset: &GzAsset) -> bool {
    fs::metadata(path).is_ok_and(|m| m.len() == asset.raw_bytes)
}

/// Finds a TinyASR companion file (`silero_vad.onnx`, `tinylid.bin`, `tinypar.tpar`):
/// prefers `<model_dir>/tinyasr/<file>`, then `<model_dir>/<file>` (direct folders),
/// then `<fallback_dir>/tinyasr/<file>`.
pub fn find_companion(
    model_path: &Path,
    fallback_dir: Option<&Path>,
    asset: &GzAsset,
) -> Option<PathBuf> {
    if let Some(dir) = model_path.parent() {
        let sub = dir.join(TINYASR_SUBDIR).join(asset.file);
        if asset_ready(&sub, asset) {
            return Some(sub);
        }
        let sibling = dir.join(asset.file);
        if asset_ready(&sibling, asset) {
            return Some(sibling);
        }
    }
    if let Some(fb) = fallback_dir {
        let sub = fb.join(TINYASR_SUBDIR).join(asset.file);
        if asset_ready(&sub, asset) {
            return Some(sub);
        }
    }
    None
}

/// `silero_vad.onnx` is mandatory to load any TinyASR pack; `tinylid` and `tinypar`
/// are downloaded alongside it and loaded opportunistically.
pub fn companions_ready(model_path: &Path, fallback_dir: Option<&Path>) -> bool {
    find_companion(model_path, fallback_dir, &ASSET_SILERO_VAD).is_some()
}

pub fn pending_download_bytes(id: &str, dir: &Path) -> Option<u64> {
    let main = pack_asset(id)?;
    let mut total = 0u64;
    if !asset_ready(&dir.join(main.file), main) {
        total += main.gz_bytes;
    }
    let sub = dir.join(TINYASR_SUBDIR);
    for comp in COMPANIONS {
        if !asset_ready(&sub.join(comp.file), comp) {
            total += comp.gz_bytes;
        }
    }
    Some(total)
}

/// Removes `<dir>/tinyasr/` companions once no TinyASR `.tzf` pack remains in `dir`.
pub fn cleanup_companions_if_unused(dir: &Path) {
    let has_other_pack = fs::read_dir(dir).ok().is_some_and(|entries| {
        entries.flatten().any(|entry| {
            entry
                .path()
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("tzf"))
        })
    });
    if has_other_pack {
        return;
    }
    let sub = dir.join(TINYASR_SUBDIR);
    for comp in COMPANIONS {
        let _ = fs::remove_file(sub.join(comp.file));
    }
    let _ = fs::remove_dir(&sub);
}

/// Downloads and verifies a TinyASR pack plus its shared companions (`silero_vad.onnx`,
/// `tinylid.bin`, `tinypar.tpar`) from `TelegramMessenger/TinyASR`, decompressing each
/// verified `.gz` stream atomically.
pub async fn download_pack(
    id: &str,
    dir: &Path,
    is_cancelled: &(dyn Fn() -> bool + Sync),
    on_progress: &(dyn Fn(u64, &str) + Sync),
) -> Result<(), String> {
    let main = pack_asset(id).ok_or("Modelo TinyASR desconocido")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let sub = dir.join(TINYASR_SUBDIR);
    fs::create_dir_all(&sub).map_err(|e| e.to_string())?;

    let mut plan: Vec<(&'static GzAsset, PathBuf)> = Vec::with_capacity(1 + COMPANIONS.len());
    let main_target = dir.join(main.file);
    if !asset_ready(&main_target, main) {
        plan.push((main, main_target));
    }
    for comp in COMPANIONS {
        let target = sub.join(comp.file);
        if !asset_ready(&target, comp) {
            plan.push((comp, target));
        }
    }
    if plan.is_empty() {
        return Ok(());
    }

    let client = reqwest::Client::builder()
        .user_agent("Whispera")
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;

    let mut completed_bytes = 0u64;
    for (asset, target) in plan {
        download_and_gunzip(
            &client,
            asset,
            &target,
            completed_bytes,
            is_cancelled,
            on_progress,
        )
        .await?;
        completed_bytes += asset.gz_bytes;
        on_progress(completed_bytes, "downloading");
    }
    Ok(())
}

async fn download_and_gunzip(
    client: &reqwest::Client,
    asset: &GzAsset,
    target: &Path,
    base_bytes: u64,
    is_cancelled: &(dyn Fn() -> bool + Sync),
    on_progress: &(dyn Fn(u64, &str) + Sync),
) -> Result<(), String> {
    let gz_part = target.with_extension(format!(
        "{}.gz.part",
        target.extension().and_then(|e| e.to_str()).unwrap_or("tmp")
    ));
    let raw_part = target.with_extension(format!(
        "{}.part",
        target.extension().and_then(|e| e.to_str()).unwrap_or("tmp")
    ));

    let url = format!(
        "https://huggingface.co/{TINYASR_REPO}/resolve/{TINYASR_REV}/{}",
        asset.remote_gz_path
    );
    let mut response = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("No se pudo conectar con Hugging Face: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Descarga rechazada: {e}"))?;

    let mut gz_file = File::create(&gz_part).map_err(|e| e.to_string())?;
    let mut gz_hasher = Sha256::new();
    let mut downloaded = 0u64;
    let mut reported = Instant::now();

    let dl_outcome: Result<(), String> = async {
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| format!("La descarga se cortó: {e}"))?
        {
            if is_cancelled() {
                return Err("Descarga cancelada".into());
            }
            downloaded += chunk.len() as u64;
            if downloaded > asset.gz_bytes {
                return Err("El archivo descargado es más grande de lo esperado".into());
            }
            gz_hasher.update(&chunk);
            gz_file
                .write_all(&chunk)
                .map_err(|e| format!("No se pudo guardar el modelo: {e}"))?;
            if reported.elapsed() > Duration::from_millis(200) {
                on_progress(base_bytes + downloaded, "downloading");
                reported = Instant::now();
            }
        }
        gz_file.flush().map_err(|e| e.to_string())?;
        let digest = hex_digest(gz_hasher.finalize());
        if downloaded != asset.gz_bytes || digest != asset.gz_sha256 {
            return Err("El archivo comprimido de TinyASR no pasó la verificación de integridad".into());
        }
        Ok(())
    }
    .await;
    drop(gz_file);

    if let Err(e) = dl_outcome {
        let _ = fs::remove_file(&gz_part);
        return Err(e);
    }

    on_progress(base_bytes + asset.gz_bytes, "verifying");
    let gz_path = gz_part.clone();
    let raw_path = raw_part.clone();
    let expected_raw_bytes = asset.raw_bytes;
    let expected_raw_sha = asset.raw_sha256;
    let unpack = tokio::task::spawn_blocking(move || {
        gunzip_and_verify(&gz_path, &raw_path, expected_raw_bytes, expected_raw_sha)
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r);

    let _ = fs::remove_file(&gz_part);
    if let Err(e) = unpack {
        let _ = fs::remove_file(&raw_part);
        return Err(e);
    }
    if target.exists() {
        let _ = fs::remove_file(target);
    }
    fs::rename(&raw_part, target).map_err(|e| {
        let _ = fs::remove_file(&raw_part);
        format!("No se pudo finalizar el archivo de TinyASR: {e}")
    })
}

fn gunzip_and_verify(
    gz_path: &Path,
    out_path: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
) -> Result<(), String> {
    let input = File::open(gz_path).map_err(|e| format!("No se pudo leer el paquete: {e}"))?;
    let mut decoder = GzDecoder::new(input);
    let mut output = File::create(out_path).map_err(|e| format!("No se pudo descomprimir: {e}"))?;
    let mut hasher = Sha256::new();
    let mut written = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = decoder
            .read(&mut buf)
            .map_err(|e| format!("Paquete TinyASR dañado: {e}"))?;
        if n == 0 {
            break;
        }
        written += n as u64;
        if written > expected_bytes {
            return Err("El archivo descomprimido de TinyASR supera el tamaño esperado".into());
        }
        hasher.update(&buf[..n]);
        output
            .write_all(&buf[..n])
            .map_err(|e| format!("No se pudo escribir el modelo descomprimido: {e}"))?;
    }
    output.flush().map_err(|e| e.to_string())?;
    let digest = hex_digest(hasher.finalize());
    if written != expected_bytes || digest != expected_sha256 {
        return Err("El modelo TinyASR descomprimido no pasó la verificación de integridad".into());
    }
    Ok(())
}

fn hex_digest(bytes: impl AsRef<[u8]>) -> String {
    bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

pub struct LoadedTinyAsr {
    pub models: Arc<Models>,
    pub device: String,
    threads: usize,
    vad_path: PathBuf,
    lid_path: Option<PathBuf>,
    lid: Mutex<Option<Arc<tinyasr::lid::Model>>>,
}

impl LoadedTinyAsr {
    pub fn load(
        model_path: &Path,
        fallback_dir: Option<&Path>,
        threads: usize,
    ) -> Result<Self, String> {
        let vad_path = find_companion(model_path, fallback_dir, &ASSET_SILERO_VAD).ok_or_else(|| {
            "Falta el detector Silero VAD de TinyASR. Reinstalá TinyASR en Configuración › Transcripción.".to_owned()
        })?;
        let mut models = Models::load_file(model_path, &vad_path)
            .map_err(|e| format!("No se pudo cargar TinyASR: {e}"))?;
        if let Some(para_path) = find_companion(model_path, fallback_dir, &ASSET_TINYPAR) {
            let _ = models.set_para_file(Some(&para_path));
        }
        let threads = threads.max(1);
        models.set_threads(threads);
        let lid_path = find_companion(model_path, fallback_dir, &ASSET_TINYLID);
        let device = format!("CPU (TinyASR, {threads} hilos)");
        Ok(Self {
            models: Arc::new(models),
            device,
            threads,
            vad_path,
            lid_path,
            lid: Mutex::new(None),
        })
    }

    pub fn languages(&self) -> Vec<String> {
        self.models.langs().into_iter().map(str::to_owned).collect()
    }

    /// Lazily loads `tinylid.bin` only when `"auto"` language detection is needed,
    /// saving ~16 MB RAM for fixed-language dictations.
    pub fn lid(&self) -> Option<Arc<tinyasr::lid::Model>> {
        let mut guard = self.lid.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref model) = *guard {
            return Some(Arc::clone(model));
        }
        let lid_path = self.lid_path.as_ref()?;
        let lid_bytes = fs::read(lid_path).ok()?;
        let mut lid = tinyasr::lid::Model::from_bytes(&lid_bytes).ok()?;
        if let Ok(vad_bytes) = fs::read(&self.vad_path) {
            let _ = lid.set_vad(&vad_bytes);
        }
        lid.set_threads(self.threads);
        let arc = Arc::new(lid);
        *guard = Some(Arc::clone(&arc));
        Some(arc)
    }
}

/// Matches a user language setting (e.g. `"es"`, `"es-AR"`, `"en-US"`) against the
/// languages bundled in a TinyASR pack. Returns `None` for `""`, `"auto"`, or any
/// language the pack does not support.
pub fn match_supported_lang(requested: &str, available: &[&str]) -> Option<String> {
    let trimmed = requested.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return None;
    }
    if let Some(&exact) = available.iter().find(|c| c.eq_ignore_ascii_case(trimmed)) {
        return Some(exact.to_owned());
    }
    let base = trimmed.split(['-', '_']).next().unwrap_or(trimmed);
    if let Some(&matched) = available.iter().find(|c| {
        c.eq_ignore_ascii_case(base)
            || c.split(['-', '_'])
                .next()
                .is_some_and(|cb| cb.eq_ignore_ascii_case(base))
    }) {
        return Some(matched.to_owned());
    }
    None
}

fn fallback_lang(available: &[&str]) -> String {
    available
        .iter()
        .find(|&&c| c.eq_ignore_ascii_case("es"))
        .or_else(|| available.first())
        .copied()
        .unwrap_or("en")
        .to_owned()
}

/// Runs `tinylid` on a bounded slice (first 12 s, expanding to the next 30 s only if the
/// opening was silent) so language detection stays fast (~50–250 ms) even on long recordings.
pub fn detect_language(
    lid: Option<&tinyasr::lid::Model>,
    pcm_16k: &[f32],
    available: &[&str],
) -> Option<String> {
    let lid = lid?;
    if pcm_16k.is_empty() || available.is_empty() {
        return None;
    }
    const FIRST_WINDOW: usize = 12 * 16_000;
    const SECOND_WINDOW: usize = 30 * 16_000;
    let first = &pcm_16k[..pcm_16k.len().min(FIRST_WINDOW)];
    if let Some((lang, _prob)) = lid.detect(first, available) {
        return Some(lang);
    }
    if pcm_16k.len() > FIRST_WINDOW {
        let end = pcm_16k.len().min(FIRST_WINDOW + SECOND_WINDOW);
        if let Some((lang, _prob)) = lid.detect(&pcm_16k[FIRST_WINDOW..end], available) {
            return Some(lang);
        }
    }
    None
}

/// Joins TinyASR words into text, honoring `Word::join` and `tinypar` newline tokens.
pub fn format_words<'a>(words: impl IntoIterator<Item = &'a Word>) -> String {
    let mut out = String::new();
    for w in words {
        if w.text.is_empty() {
            continue;
        }
        if !out.is_empty() && !w.join && !out.ends_with('\n') && !w.text.starts_with('\n') {
            out.push(' ');
        }
        out.push_str(&w.text);
    }
    out
}

/// Full-context batch transcription of 16 kHz mono f32 PCM with TinyASR.
pub fn transcribe_pcm(
    models: &Models,
    lid: Option<&tinyasr::lid::Model>,
    pcm_16k: &[f32],
    requested_lang: &str,
    vocab: &[String],
) -> Result<String, String> {
    if pcm_16k.len() < 1_600 {
        return Ok(String::new());
    }
    let available = models.langs();
    let lang = match_supported_lang(requested_lang, &available)
        .or_else(|| detect_language(lid, pcm_16k, &available))
        .unwrap_or_else(|| fallback_lang(&available));
    let mut tr = Transcription::new(models, &lang, tinyasr::DEFAULT_BEAM)
        .map_err(|e| format!("Falló la sesión de TinyASR: {e}"))?;
    if !vocab.is_empty() {
        let refs: Vec<&str> = vocab.iter().map(String::as_str).collect();
        tr.set_context_phrases(&refs, tinyasr::DEFAULT_CONTEXT_SCORE);
    }
    tr.push(pcm_16k);
    tr.finish();
    let mut all_words = Vec::new();
    for piece in tr {
        all_words.extend(piece);
    }
    Ok(format_words(all_words.iter()))
}

#[derive(Default)]
pub struct StreamTranscript {
    committed: Vec<Word>,
    open: Vec<Word>,
    tail: Vec<Word>,
}

impl StreamTranscript {
    pub fn apply(&mut self, events: Vec<Event>) -> bool {
        let mut changed = false;
        for ev in events {
            match ev {
                Event::Commit(words) => {
                    if !words.is_empty() {
                        self.committed.extend(words);
                        changed = true;
                    }
                }
                Event::Replace(words) => {
                    self.committed = words;
                    self.open.clear();
                    self.tail.clear();
                    changed = true;
                }
                Event::Partial { open, tail } => {
                    self.open = open;
                    self.tail = tail;
                    changed = true;
                }
                Event::Eou { .. } => {}
            }
        }
        changed
    }

    /// Single-line live text for the dictation pill (commits + open re-decode + live tail).
    pub fn live_text(&self) -> String {
        let raw = format_words(
            self.committed
                .iter()
                .chain(self.open.iter())
                .chain(self.tail.iter()),
        );
        raw.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Authoritative final transcript after `Session::finish()` (preserves `tinypar` breaks).
    pub fn final_text(&self) -> String {
        if !self.committed.is_empty() {
            format_words(self.committed.iter()).trim().to_owned()
        } else {
            self.live_text()
        }
    }
}

fn open_session<'m>(
    models: &'m Models,
    lang: &str,
    vocab: &[String],
    low_cpu: bool,
) -> Option<Session<'m>> {
    let opt = Options {
        beam: tinyasr::DEFAULT_BEAM,
        low_cpu,
        ..Default::default()
    };
    let mut session = Session::new(models, lang, opt).ok()?;
    if !vocab.is_empty() {
        let refs: Vec<&str> = vocab.iter().map(String::as_str).collect();
        session.set_context_phrases(&refs, tinyasr::DEFAULT_CONTEXT_SCORE);
    }
    Some(session)
}

/// Live CPU streaming worker for TinyASR. Runs without holding `local_asr::LOADED`
/// because `tinyasr::Models` is immutable and `Send + Sync`.
#[allow(clippy::too_many_arguments)]
pub fn run_live_stream(
    models: Arc<Models>,
    lid: Option<Arc<tinyasr::lid::Model>>,
    session_dir: PathBuf,
    settings: Settings,
    rules: Vec<Rule>,
    vocab: Vec<String>,
    stop: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    orphan_grace: Duration,
    on_partial: impl Fn(String),
    still_active: impl Fn() -> bool,
) -> Option<String> {
    let manifest_path = session_dir.join("session.json");
    let pcm_path = session_dir.join("audio.pcm");
    let wait_until = Instant::now() + Duration::from_secs(2);
    let sample_rate = loop {
        if cancel.load(Ordering::SeqCst) {
            return None;
        }
        if let Ok(raw) = fs::read(&manifest_path) {
            if let Ok(manifest) = serde_json::from_slice::<crate::audio::Manifest>(&raw) {
                if manifest.sample_rate > 0 {
                    break manifest.sample_rate;
                }
            }
        }
        if Instant::now() >= wait_until || stop.load(Ordering::SeqCst) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };

    let available = models.langs();
    let fixed_lang = match_supported_lang(&settings.language, &available);
    let low_cpu = settings.low_memory_mode;
    let mut session = fixed_lang
        .as_deref()
        .and_then(|lang| open_session(&models, lang, &vocab, low_cpu));
    let mut auto_buf: Vec<f32> = Vec::new();
    let mut last_lid_samples = 0usize;
    let mut transcript = StreamTranscript::default();
    let mut last_partial = String::new();

    let mut offset = 0u64;
    let mut fed_samples = 0usize;
    // ~125 ms chunks for snappy live word updates on the pill.
    let min_bytes = ((sample_rate as usize) / 8).max(1_280) * 2;
    let mut read_buf = Vec::with_capacity(min_bytes * 2);
    let mut inactive_since: Option<Instant> = None;

    const AUTO_MIN_SAMPLES: usize = 16_000; // 1.0 s before first tinylid attempt
    const AUTO_RETRY_STEP: usize = 8_000; // retry every 0.5 s until speech appears
    const AUTO_MAX_SAMPLES: usize = 48_000; // 3.0 s cap before falling back

    loop {
        if cancel.load(Ordering::SeqCst) {
            return None;
        }
        let stopping = stop.load(Ordering::SeqCst);
        if !stopping {
            if still_active() {
                inactive_since = None;
            } else if inactive_since.get_or_insert_with(Instant::now).elapsed() >= orphan_grace {
                return None;
            }
        }
        let mut stop_read_failed = false;
        match fs::metadata(&pcm_path) {
            Ok(meta) => {
                let available_bytes = super::stream_read_len(
                    meta.len().saturating_sub(offset),
                    sample_rate,
                    stopping,
                );
                if available_bytes >= min_bytes || (stopping && available_bytes >= 2) {
                    let mut complete = false;
                    if let Ok(mut file) = File::open(&pcm_path) {
                        if file.seek(SeekFrom::Start(offset)).is_ok() {
                            read_buf.resize(available_bytes, 0);
                            if file.read_exact(&mut read_buf).is_ok() {
                                complete = true;
                            }
                        }
                    }
                    if complete {
                        offset += available_bytes as u64;
                        let pcm_16k = super::resample_le_i16_mono_to_16k(&read_buf, sample_rate);
                        if !pcm_16k.is_empty() {
                            fed_samples += pcm_16k.len();
                            if let Some(ref mut s) = session {
                                let events = s.push(&pcm_16k);
                                if transcript.apply(events) {
                                    let live = transcript.live_text();
                                    if !live.is_empty() && live != last_partial {
                                        last_partial = live.clone();
                                        on_partial(live);
                                    }
                                }
                            } else {
                                auto_buf.extend_from_slice(&pcm_16k);
                                let ready_for_lid = auto_buf.len() >= AUTO_MIN_SAMPLES
                                    && (last_lid_samples == 0
                                        || auto_buf.len() - last_lid_samples >= AUTO_RETRY_STEP
                                        || auto_buf.len() >= AUTO_MAX_SAMPLES
                                        || stopping);
                                if ready_for_lid {
                                    last_lid_samples = auto_buf.len();
                                    let detected =
                                        detect_language(lid.as_deref(), &auto_buf, &available);
                                    let chosen = detected.or_else(|| {
                                        (auto_buf.len() >= AUTO_MAX_SAMPLES || stopping)
                                            .then(|| fallback_lang(&available))
                                    });
                                    if let Some(lang) = chosen {
                                        let mut s =
                                            open_session(&models, &lang, &vocab, low_cpu)?;
                                        let buffered = std::mem::take(&mut auto_buf);
                                        let events = s.push(&buffered);
                                        if transcript.apply(events) {
                                            let live = transcript.live_text();
                                            if !live.is_empty() && live != last_partial {
                                                last_partial = live.clone();
                                                on_partial(live);
                                            }
                                        }
                                        session = Some(s);
                                    }
                                }
                            }
                        }
                    } else if stopping {
                        stop_read_failed = true;
                    }
                }
            }
            Err(_) => {
                if stopping {
                    stop_read_failed = true;
                }
            }
        }
        if stopping {
            if stop_read_failed {
                return None;
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(35));
    }

    if cancel.load(Ordering::SeqCst) || fed_samples < 1_600 {
        return None;
    }
    if session.is_none() && !auto_buf.is_empty() {
        let lang = detect_language(lid.as_deref(), &auto_buf, &available)
            .unwrap_or_else(|| fallback_lang(&available));
        let mut s = open_session(&models, &lang, &vocab, low_cpu)?;
        let events = s.push(&auto_buf);
        transcript.apply(events);
        session = Some(s);
    }
    let mut session = session?;
    let final_events = session.finish();
    transcript.apply(final_events);
    let raw = transcript.final_text();
    if raw.trim().is_empty() {
        return None;
    }
    let _ = &rules;
    let cleaned = crate::local_cleanup::clean_transcript(&raw, &vocab, settings.spoken_formatting);
    (!cleaned.trim().is_empty()).then_some(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_supported_lang_handles_exact_regional_and_auto() {
        let langs = ["en", "es", "it", "pt"];
        assert_eq!(match_supported_lang("es", &langs).as_deref(), Some("es"));
        assert_eq!(match_supported_lang("ES-AR", &langs).as_deref(), Some("es"));
        assert_eq!(match_supported_lang("pt_BR", &langs).as_deref(), Some("pt"));
        assert_eq!(match_supported_lang("en-US", &langs).as_deref(), Some("en"));
        assert_eq!(match_supported_lang("auto", &langs), None);
        assert_eq!(match_supported_lang("", &langs), None);
        assert_eq!(match_supported_lang("ja", &langs), None);
    }

    #[test]
    fn format_words_respects_join_and_tinypar_newlines() {
        let w = |text: &str, join: bool| Word {
            text: text.to_owned(),
            start: 0.0,
            end: 0.1,
            join,
        };
        let words = vec![
            w("Hola", false),
            w("mundo.", false),
            w("\n\n", true),
            w("Segunda", true),
            w("línea.", false),
        ];
        assert_eq!(format_words(words.iter()), "Hola mundo.\n\nSegunda línea.");
    }

    #[test]
    fn stream_transcript_tracks_partial_commit_and_replace() {
        let w = |text: &str, join: bool| Word {
            text: text.to_owned(),
            start: 0.0,
            end: 0.1,
            join,
        };
        let mut st = StreamTranscript::default();
        assert!(st.apply(vec![Event::Partial {
            open: vec![w("Hola", false)],
            tail: vec![w("mundo", false)],
        }]));
        assert_eq!(st.live_text(), "Hola mundo");

        assert!(st.apply(vec![
            Event::Commit(vec![w("Hola", false), w("mundo.", false)]),
            Event::Partial {
                open: vec![],
                tail: vec![w("Seguimos", false)],
            },
        ]));
        assert_eq!(st.live_text(), "Hola mundo. Seguimos");

        assert!(st.apply(vec![Event::Replace(vec![
            w("Hola", false),
            w("mundo.", false),
            w("\n\n", true),
            w("Seguimos.", true),
        ])]));
        assert_eq!(st.live_text(), "Hola mundo. Seguimos.");
        assert_eq!(st.final_text(), "Hola mundo.\n\nSeguimos.");
    }

    #[test]
    fn gunzip_and_verify_validates_hash_and_size() {
        use flate2::{write::GzEncoder, Compression};
        let dir = std::env::temp_dir().join(format!("whispera-tinyasr-gz-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let gz = dir.join("sample.gz");
        let out = dir.join("sample.bin");
        let payload = b"hola tinyasr prueba de descompresion verificada";
        {
            let mut enc = GzEncoder::new(File::create(&gz).unwrap(), Compression::default());
            enc.write_all(payload).unwrap();
            enc.finish().unwrap();
        }
        let sha = hex_digest(Sha256::digest(payload));
        gunzip_and_verify(&gz, &out, payload.len() as u64, &sha).unwrap();
        assert_eq!(fs::read(&out).unwrap(), payload);

        // Wrong hash fails.
        assert!(gunzip_and_verify(&gz, &out, payload.len() as u64, &"0".repeat(64)).is_err());
        // Truncated expected size (zip-bomb guard) fails.
        assert!(gunzip_and_verify(&gz, &out, 5, &sha).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_assets_have_valid_sha256_and_sizes() {
        for asset in std::iter::once(&ASSET_EN_ES_IT_PT).chain(COMPANIONS.iter()) {
            assert_eq!(asset.gz_sha256.len(), 64);
            assert_eq!(asset.raw_sha256.len(), 64);
            assert!(asset.gz_bytes > 0 && asset.raw_bytes >= asset.gz_bytes);
            assert!(!asset.file.is_empty() && asset.remote_gz_path.ends_with(".gz"));
        }
    }

    /// Real-audio end-to-end test (batch + live streaming + hotwords) when the local
    /// benchmark models exist on disk in `E:\Code Apps\tinyasr\bench-models`.
    #[test]
    #[ignore]
    fn real_audio_batch_and_live_streaming() {
        let models_dir = Path::new(r"E:\Code Apps\tinyasr\bench-models");
        let model_path = models_dir.join(ASSET_EN_ES_IT_PT.file);
        let jfk_path = models_dir.join("jfk.wav");
        assert!(model_path.exists(), "missing {}", model_path.display());
        assert!(jfk_path.exists(), "missing {}", jfk_path.display());

        let loaded = LoadedTinyAsr::load(&model_path, None, tinyasr_threads()).unwrap();
        assert_eq!(loaded.languages(), vec!["en", "es", "it", "pt"]);

        // 1. Batch transcription with auto language detection
        let wav = fs::read(&jfk_path).unwrap();
        let pcm = super::super::pcm_16k(&wav).unwrap();
        let lid = loaded.lid().expect("tinylid available");
        let batch = transcribe_pcm(&loaded.models, Some(&lid), &pcm, "auto", &[]).unwrap();
        assert!(
            batch.to_lowercase().contains("fellow americans"),
            "unexpected batch output: {batch}"
        );

        // 2. Live streaming end-to-end via session.json + audio.pcm tailing
        let session_dir =
            std::env::temp_dir().join(format!("whispera-tinyasr-live-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&session_dir).unwrap();
        fs::write(
            session_dir.join("session.json"),
            r#"{"id":"test","created_at":"2026-12-31T00:00:00Z","sample_rate":16000}"#,
        )
        .unwrap();
        let pcm_path = session_dir.join("audio.pcm");
        let mut pcm_file = File::create(&pcm_path).unwrap();

        let partials = Arc::new(Mutex::new(Vec::<String>::new()));
        let partials_cb = partials.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let cancel_bg = cancel.clone();
        let models_arc = Arc::clone(&loaded.models);
        let dir_bg = session_dir.clone();
        let mut settings = Settings::default();
        settings.language = "en".into();
        let handle = std::thread::spawn(move || {
            run_live_stream(
                models_arc,
                None,
                dir_bg,
                settings,
                Vec::new(),
                Vec::new(),
                stop_bg,
                cancel_bg,
                Duration::from_secs(8),
                move |p| {
                    partials_cb.lock().unwrap().push(p);
                },
                || true,
            )
        });

        // Stream jfk.wav's 16 kHz PCM in 200 ms chunks while the live worker tails it.
        let (_, pcm_le) = super::super::pcm16_mono_slice(&wav).expect("jfk 16k mono pcm");
        for chunk in pcm_le.chunks(16_000 * 2 / 5) {
            pcm_file.write_all(chunk).unwrap();
            pcm_file.flush().unwrap();
            std::thread::sleep(Duration::from_millis(45));
        }
        stop.store(true, Ordering::SeqCst);
        let final_text = handle.join().unwrap().expect("live stream produced text");
        let seen_partials = partials.lock().unwrap().clone();
        assert!(!seen_partials.is_empty(), "expected live partial updates while streaming");
        assert!(
            final_text.to_lowercase().contains("fellow americans"),
            "unexpected live final text: {final_text}"
        );
        let _ = fs::remove_dir_all(&session_dir);
    }
}
