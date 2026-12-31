//! On-device transcription through transcribe.cpp 0.6.0: Vulkan on Windows, Metal on macOS,
//! CPU as the fallback. Supports the curated GGUF catalog (pinned by revision and SHA-256),
//! user-imported `.gguf`/`.bin` models, read-only Hugging Face Hub cache discovery, and a
//! configurable models directory.
use crate::{
    local_models_custom::{self, CustomModelEntry, HfFoundModel},
    storage::{Rule, Settings},
};
#[path = "tinyasr_engine.rs"]
mod tinyasr_engine;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, Once, OnceLock, RwLock,
    },
    time::{Duration, Instant},
};
use transcribe_cpp::{
    Backend, Device, DeviceType, Feature, Model, ModelOptions, RunExtension, RunOptions, Session,
    SessionOptions, StreamOptions, TimestampKind, VadOptions, VadSession, VadSessionOptions,
    WhisperRunOptions,
};

pub struct Spec {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub architecture: &'static str,
    file: &'static str,
    repository: &'static str,
    revision: &'static str,
    pub bytes: u64,
    sha256: &'static str,
    /// Model accepts a language hint (Whisper, Cohere, Qwen3-ASR, Nemotron, Parakeet Unified EN).
    language_hint: bool,
    /// Model uses locale codes like `es-ES` instead of bare ISO codes.
    locale_hint: bool,
    /// Model advertises vocabulary / prompt support.
    supports_vocabulary: bool,
    /// Model advertises streaming decoding support.
    supports_streaming: bool,
    pub languages: &'static [&'static str],
}

const PARAKEET_V3_LANGS: &[&str] = &[
    "es", "en", "pt", "fr", "de", "it", "nl", "pl", "ru", "uk", "ro", "cs", "sk", "bg", "hr",
    "da", "et", "fi", "el", "hu", "lv", "lt", "mt", "sl", "sv",
];
const TINYASR_ES_EN_LANGS: &[&str] = &["en", "es", "it", "pt"];
const COHERE_LANGS: &[&str] = &[
    "es", "en", "pt", "fr", "de", "it", "nl", "pl", "el", "ar", "ja", "zh", "vi", "ko",
];
const QWEN_LANGS: &[&str] = &[
    "es", "en", "pt", "zh", "yue", "ar", "de", "fr", "id", "it", "ko", "ru", "th", "vi", "ja",
    "tr", "hi", "ms", "nl", "sv", "da", "fi", "pl", "cs", "fil", "fa", "el", "ro", "hu", "mk",
];
const NEMOTRON_LANGS: &[&str] = &[
    "es", "en", "pt", "fr", "de", "it", "nl", "tr", "ru", "uk", "pl", "cs", "sk", "bg", "hr",
    "ro", "hu", "sv", "da", "fi", "et", "ar", "hi", "ja", "ko", "zh", "vi",
];
const GRANITE_LANGS: &[&str] = &["es", "en", "pt", "fr", "de", "it", "ja"];

pub const MODELS: &[Spec] = &[
    Spec {
        id: "parakeet-v3",
        name: "Parakeet v3",
        description: "El más rápido (≈0,3 s). 25 idiomas con autodetección; en frases muy cortas puede confundir idioma.",
        architecture: "parakeet",
        file: "parakeet-tdt-0.6b-v3-Q8_0.gguf",
        repository: "handy-computer/parakeet-tdt-0.6b-v3-gguf",
        revision: "85ac09ea12fc4b1112fa76810059364bc6adc9de",
        bytes: 739_508_576,
        sha256: "5859f77944efcd8eafa23a6350731960b2b55b2203df51f319665c807d802cc7",
        language_hint: false,
        locale_hint: false,
        supports_vocabulary: false,
        supports_streaming: false,
        languages: PARAKEET_V3_LANGS,
    },
    Spec {
        id: tinyasr_engine::PACK_EN_ES_IT_PT_ID,
        name: "TinyASR (ES/EN/IT/PT)",
        description: "Ultraliviano en CPU (35 MB, ~80 MB RAM, sin GPU). Texto en vivo, diccionario nativo y autodetección de idioma.",
        architecture: "tinyasr",
        file: tinyasr_engine::ASSET_EN_ES_IT_PT.file,
        repository: tinyasr_engine::TINYASR_REPO,
        revision: tinyasr_engine::TINYASR_REV,
        bytes: tinyasr_engine::ASSET_EN_ES_IT_PT.raw_bytes,
        sha256: tinyasr_engine::ASSET_EN_ES_IT_PT.raw_sha256,
        language_hint: true,
        locale_hint: false,
        supports_vocabulary: true,
        supports_streaming: true,
        languages: TINYASR_ES_EN_LANGS,
    },
    Spec {
        id: "whisper-turbo",
        name: "Whisper large-v3-turbo",
        description: "Multilingüe, fija el idioma (español) y usa tu diccionario en el prompt. Tarda ≈1 s.",
        architecture: "whisper",
        file: "whisper-large-v3-turbo-Q8_0.gguf",
        repository: "handy-computer/whisper-large-v3-turbo-gguf",
        revision: "d222c9f621c1128299248f2ded4d8a1820519780",
        bytes: 886_381_824,
        sha256: "d5e65f2b0828802ae2c231673d31982cebe3a778c95d9494a9f3efee6bd17448",
        language_hint: true,
        locale_hint: false,
        supports_vocabulary: true,
        supports_streaming: false,
        languages: &["*"],
    },
    Spec {
        id: "cohere-2-nano",
        name: "Cohere Transcribe 2 Nano",
        description: "Muy liviano (528 MB) y veloz en 14 idiomas incluido español, con autodetección.",
        architecture: "cohere_v2",
        file: "cohere-transcribe-2.0-nano-Q8_0.gguf",
        repository: "handy-computer/cohere-transcribe-2.0-nano-gguf",
        revision: "e964315c3683c5c767418452ccce0819f455ac11",
        bytes: 527_797_280,
        sha256: "2afb16bce03e75f2c25aefc3dbc0eaba8734a98a6ddb3bba50147d6b6fcbcd89",
        language_hint: true,
        locale_hint: false,
        supports_vocabulary: false,
        supports_streaming: false,
        languages: COHERE_LANGS,
    },
    Spec {
        id: "cohere-2",
        name: "Cohere Transcribe 2",
        description: "Máxima precisión en 14 idiomas incluido español, con autodetección (requiere más VRAM).",
        architecture: "cohere_v2",
        file: "cohere-transcribe-2.0-Q8_0.gguf",
        repository: "handy-computer/cohere-transcribe-2.0-gguf",
        revision: "c5ee570b152bafdede71a08da15a10526d889209",
        bytes: 2_352_361_856,
        sha256: "5541edf296d1c2eac72aa299d653ad750dc1161c8986e1a3df560c3f1507d9ca",
        language_hint: true,
        locale_hint: false,
        supports_vocabulary: false,
        supports_streaming: false,
        languages: COHERE_LANGS,
    },
    Spec {
        id: "qwen3-asr-0.6b",
        name: "Qwen3-ASR 0.6B",
        description: "30 idiomas incluido español; lee tu vocabulario del diccionario al transcribir.",
        architecture: "qwen3_asr",
        file: "Qwen3-ASR-0.6B-Q8_0.gguf",
        repository: "handy-computer/Qwen3-ASR-0.6B-gguf",
        revision: "e4e16599b900eb0cb36e524514756bb92eb092b7",
        bytes: 850_423_456,
        sha256: "f081b2d5e23bd669d92cc331d722a8a0681943b8e6f34b48996fd5c319b5acd8",
        language_hint: true,
        locale_hint: false,
        supports_vocabulary: true,
        supports_streaming: false,
        languages: QWEN_LANGS,
    },
    Spec {
        id: "qwen3-asr-1.7b",
        name: "Qwen3-ASR 1.7B",
        description: "Versión grande de Qwen3-ASR (30 idiomas) con mayor precisión y soporte de vocabulario.",
        architecture: "qwen3_asr",
        file: "Qwen3-ASR-1.7B-Q8_0.gguf",
        repository: "handy-computer/Qwen3-ASR-1.7B-gguf",
        revision: "0e0a596e3959c3f3f2ab7d443a5b6f0f4a4bba6f",
        bytes: 2_185_030_624,
        sha256: "9a0d81792dfea2d5f278b8a63deb3ea6e02139ce42c2301f32ea19c4f77526b7",
        language_hint: true,
        locale_hint: false,
        supports_vocabulary: true,
        supports_streaming: false,
        languages: QWEN_LANGS,
    },
    Spec {
        id: "nemotron-3.5-asr",
        name: "Nemotron 3.5 ASR",
        description: "NVIDIA FastConformer (27 idiomas incluido español) con hint de idioma y streaming.",
        architecture: "parakeet",
        file: "nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf",
        repository: "handy-computer/nemotron-3.5-asr-streaming-0.6b-gguf",
        revision: "53ce288f69326b415aeef030cfcb02a08a8096dd",
        bytes: 751_094_240,
        sha256: "b94545b313b3223fda7b2857a52681da813935c2127643d1e9ff0c23d988089c",
        language_hint: true,
        locale_hint: true,
        supports_vocabulary: false,
        supports_streaming: true,
        languages: NEMOTRON_LANGS,
    },
    Spec {
        id: "granite-speech-5",
        name: "Granite Speech 5.0",
        description: "Modelo liviano de IBM (506 MB) en 7 idiomas incluido español, con puntuación nativa.",
        architecture: "granite_speech5_ctc",
        file: "granite-speech-5.0-470m-turboctc-multilingual-Q8_0.gguf",
        repository: "17slever17/granite-speech-5.0-470m-turboctc-multilingual-GGUF",
        revision: "62f64d9d5ad35989b06caf199cafe7155944a22b",
        bytes: 505_663_136,
        sha256: "f3efdc05b85b3a764bb5bb7022e69f61cafcecc11605c881c6396a6ed07ec91b",
        language_hint: false,
        locale_hint: false,
        supports_vocabulary: false,
        supports_streaming: false,
        languages: GRANITE_LANGS,
    },
    Spec {
        id: "parakeet-unified-en",
        name: "Parakeet Unified English",
        description: "Solo inglés, el más rápido con soporte de streaming en GPU.",
        architecture: "parakeet",
        file: "parakeet-unified-en-0.6b-Q8_0.gguf",
        repository: "handy-computer/parakeet-unified-en-0.6b-gguf",
        revision: "7e948f21b7bdbac698d3318db9d350f1096f3b6c",
        bytes: 731_357_568,
        sha256: "4b50b6dd862bf6e346929aaf4f5eaacec003bfa3f56462d6c874b41ef2f38795",
        language_hint: true,
        locale_hint: false,
        supports_vocabulary: false,
        supports_streaming: true,
        languages: &["en"],
    },
];

pub fn spec(id: &str) -> Option<&'static Spec> {
    MODELS.iter().find(|m| m.id == id)
}

pub fn match_catalog_file(file_name: &str, bytes: u64) -> Option<String> {
    MODELS
        .iter()
        .find(|m| m.file.eq_ignore_ascii_case(file_name) && m.bytes == bytes)
        .map(|m| m.id.to_owned())
}

pub fn is_known_model(id: &str) -> bool {
    spec(id).is_some() || local_models_custom::is_custom_id(id)
}

#[derive(Clone)]
struct ResolvedModel {
    id: String,
    architecture: String,
    path: PathBuf,
    language_hint: bool,
    locale_hint: bool,
}

/// Picks the language hint to send, or `None` for the model default /
/// autodetection. transcribe.cpp rejects the whole run with
/// "unsupported language" when the hint is not one the model advertises
/// (e.g. `es` on an English-only model), so an unsupported choice must
/// never reach it. Bare ISO codes are preferred: they are always accepted
/// when advertised, while region forms (`es-ES`) are only accepted when
/// they alias the same trained prompt slot.
fn language_for(
    requested: &str,
    accepts_hint: bool,
    locale_hint: bool,
    advertised: &[String],
) -> Option<String> {
    let requested = requested.trim();
    if !accepts_hint || requested.is_empty() || requested == "auto" {
        return None;
    }
    let listed = |code: &str| advertised.iter().any(|l| l.eq_ignore_ascii_case(code));
    let open = advertised.is_empty() || listed("*");
    if open || listed(requested) {
        return Some(requested.to_owned());
    }
    let locale = nemotron_locale(requested);
    if locale_hint && listed(&locale) {
        return Some(locale);
    }
    None
}

/// Ranges decoded for one take. A windowed model splits long audio at natural pauses
/// (`smart_pause_chunking`) or into near-equal fixed windows; others get one range.
fn chunk_plan(
    pcm: &[f32],
    chunk: usize,
    windowed: bool,
    smart_pause_chunking: bool,
) -> Vec<std::ops::Range<usize>> {
    if windowed && smart_pause_chunking && pcm.len() > chunk {
        crate::pause_segmenter::split_at_pauses(pcm, chunk)
            .into_iter()
            .map(|(start, end)| start..end)
            .collect()
    } else {
        chunk_ranges(pcm.len(), chunk)
    }
}

/// Splits `len` samples into near-equal windows of at most `max` samples, so
/// a take just over the window does not end in a tiny tail chunk (which
/// models tend to fill with invented words).
fn chunk_ranges(len: usize, max: usize) -> Vec<std::ops::Range<usize>> {
    if len == 0 {
        return Vec::new();
    }
    if max == 0 || len <= max {
        return vec![0..len];
    }
    let count = len.div_ceil(max);
    let size = len.div_ceil(count);
    (0..count)
        .map(|i| (i * size)..((i + 1) * size).min(len))
        .filter(|r| !r.is_empty())
        .collect()
}

fn nemotron_locale(code: &str) -> String {
    match code {
        "en" => "en-US",
        "es" => "es-ES",
        "pt" => "pt-BR",
        "fr" => "fr-FR",
        "de" => "de-DE",
        "it" => "it-IT",
        "nl" => "nl-NL",
        "tr" => "tr-TR",
        "ru" => "ru-RU",
        "uk" => "uk-UA",
        "pl" => "pl-PL",
        "cs" => "cs-CZ",
        "sk" => "sk-SK",
        "bg" => "bg-BG",
        "hr" => "hr-HR",
        "ro" => "ro-RO",
        "hu" => "hu-HU",
        "sv" => "sv-SE",
        "da" => "da-DK",
        "fi" => "fi-FI",
        "et" => "et-EE",
        "ar" => "ar-AR",
        "hi" => "hi-IN",
        "ja" => "ja-JP",
        "ko" => "ko-KR",
        "zh" => "zh-CN",
        "vi" => "vi-VN",
        other => other,
    }
    .to_owned()
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Install {
    /// "", "downloading", "verifying" or "error".
    pub phase: String,
    pub model: String,
    pub downloaded: u64,
    pub total: u64,
    pub error: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelStatus {
    id: String,
    name: String,
    description: String,
    bytes: u64,
    installed: bool,
    architecture: String,
    /// `"catalog"`, `"import"` or `"huggingface"`.
    source: String,
    languages: Vec<String>,
    supports_vocabulary: bool,
    supports_streaming: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    models: Vec<ModelStatus>,
    install: Install,
    /// Device of the loaded model, e.g. "NVIDIA GeForce GTX 1660 Ti (vulkan)".
    device: String,
    loaded: String,
    /// Why the selected model could not be loaded, if it failed.
    error: String,
    /// Active directory where downloaded/imported models are stored.
    models_dir: String,
    /// The configured `models_dir` setting currently applied ("" = default).
    custom_models_dir: String,
    /// A model load is in progress right now.
    loading: bool,
}

enum LoadedBackend {
    TranscribeCpp {
        // Drop the session before the model handle.
        session: Session,
        _model: Model,
    },
    TinyAsr(tinyasr_engine::LoadedTinyAsr),
}

struct LoadedModel {
    id: String,
    /// File the model was loaded from; a `models_dir` change can resolve the same id elsewhere.
    path: PathBuf,
    /// Languages the loaded model advertises (empty = unknown).
    languages: Vec<String>,
    architecture: String,
    supports_vocabulary: bool,
    supports_context_prompt: bool,
    supports_streaming: bool,
    is_gpu: bool,
    device_key: Option<String>,
    backend: LoadedBackend,
    device: String,
    max_audio_ms: i64,
}

static INSTALL: Mutex<Install> = Mutex::new(Install {
    phase: String::new(),
    model: String::new(),
    downloaded: 0,
    total: 0,
    error: String::new(),
});
static CANCEL: AtomicBool = AtomicBool::new(false);
static LOADED: Mutex<Option<LoadedModel>> = Mutex::new(None);
/// `(id, device)` of the loaded model, readable while a dictation holds `LOADED`.
static LOADED_INFO: Mutex<Option<(String, String)>> = Mutex::new(None);
static LOADING: AtomicBool = AtomicBool::new(false);
static LAST_USED: Mutex<Option<Instant>> = Mutex::new(None);
static DETECTOR_LAST_USED: Mutex<Option<Instant>> = Mutex::new(None);
static LOAD_ERROR: Mutex<String> = Mutex::new(String::new());
static WARMED_MODELS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
static CUSTOM_MODELS_DIR: RwLock<Option<PathBuf>> = RwLock::new(None);
const IDLE_UNLOAD: Duration = Duration::from_secs(120);
const DETECTOR_IDLE_UNLOAD: Duration = Duration::from_secs(90);
/// Light mode or low RAM: the model and Silero VAD leave RAM after 45 s without use.
const LEAN_IDLE_UNLOAD: Duration = Duration::from_secs(45);
/// After a transcription in Light mode or critical RAM the model is dropped once this
/// passes without another use (back-to-back tail chunks of one take reuse it).
const UNLOAD_AFTER_USE_GRACE: Duration = Duration::from_secs(3);
/// A speculative preload is skipped when the model file needs more than this share of
/// the free RAM.
const PRELOAD_MAX_SHARE_PERCENT: u64 = 65;
/// User's Light mode (`settings.low_memory_mode`), mirrored by `memory_guard`.
static LOW_MEMORY_MODE: AtomicBool = AtomicBool::new(false);
/// Bumped on every model use, so a pending release can tell it was used again.
static USE_GENERATION: AtomicU64 = AtomicU64::new(0);
static LAST_PRELOAD_NOTE: Mutex<Option<(String, Instant)>> = Mutex::new(None);
const COHERE_MAX_CHUNK_MS: i64 = 35_000;

fn warmed_models() -> &'static Mutex<HashSet<String>> {
    WARMED_MODELS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn touch_last_used() {
    USE_GENERATION.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut last) = LAST_USED.lock() {
        *last = Some(Instant::now());
    }
}

pub fn set_low_memory_mode(enabled: bool) {
    LOW_MEMORY_MODE.store(enabled, Ordering::SeqCst);
}

fn lean_now() -> bool {
    LOW_MEMORY_MODE.load(Ordering::SeqCst) || crate::memory_guard::is_low_memory()
}

/// How long the loaded model may stay idle: 2 min normally, 45 s in Light mode or low RAM.
fn idle_unload_after(lean: bool) -> Duration {
    if lean { LEAN_IDLE_UNLOAD } else { IDLE_UNLOAD }
}

fn detector_idle_unload_after(lean: bool) -> Duration {
    if lean { LEAN_IDLE_UNLOAD } else { DETECTOR_IDLE_UNLOAD }
}

/// Whether the model should leave RAM as soon as a transcription ends.
fn unload_after_use(low_memory_mode: bool, available_mb: Option<u64>) -> bool {
    low_memory_mode || available_mb.is_some_and(|mb| mb < crate::memory_guard::CRITICAL_AVAILABLE_MB)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreloadDecision {
    Load,
    SkipLightMode,
    SkipLowMemory,
    SkipTooLarge { model_mb: u64, available_mb: u64 },
}

/// A preload the user triggered (a dictation starting) always loads: the take needs the
/// model anyway and loading while they speak hides the latency. A speculative one (after
/// saving settings) never competes with the rest of the system for scarce RAM.
fn preload_decision(
    speculative: bool,
    low_memory_mode: bool,
    low_memory: bool,
    model_bytes: Option<u64>,
    available_mb: Option<u64>,
) -> PreloadDecision {
    if !speculative {
        return PreloadDecision::Load;
    }
    if low_memory_mode {
        return PreloadDecision::SkipLightMode;
    }
    if low_memory {
        return PreloadDecision::SkipLowMemory;
    }
    if let (Some(bytes), Some(available_mb)) = (model_bytes, available_mb) {
        let model_mb = bytes.div_ceil(1_048_576);
        if model_mb.saturating_mul(100) > available_mb.saturating_mul(PRELOAD_MAX_SHARE_PERCENT) {
            return PreloadDecision::SkipTooLarge { model_mb, available_mb };
        }
    }
    PreloadDecision::Load
}

impl PreloadDecision {
    fn message(self) -> Option<String> {
        match self {
            Self::Load => None,
            Self::SkipLightMode => Some("Modelo local: no se precarga en segundo plano (Modo Liviano). Se cargará al dictar.".into()),
            Self::SkipLowMemory => Some("Modelo local: no se precarga en segundo plano porque la RAM libre es baja. Se cargará al dictar.".into()),
            Self::SkipTooLarge { model_mb, available_mb } => Some(format!(
                "Modelo local: no se precarga en segundo plano ({model_mb} MB del modelo superan el {PRELOAD_MAX_SHARE_PERCENT}% de los {available_mb} MB de RAM libre). Se cargará al dictar."
            )),
        }
    }
}

/// Logs a skipped preload once, not on every settings save.
fn note_preload_skip(message: &str) {
    let mut last = LAST_PRELOAD_NOTE.lock().unwrap_or_else(|e| e.into_inner());
    let repeated = last
        .as_ref()
        .is_some_and(|(text, at)| text == message && at.elapsed() < Duration::from_secs(600));
    if !repeated {
        *last = Some((message.to_owned(), Instant::now()));
        drop(last);
        crate::memory_guard::note(message);
    }
}

/// Drops the loaded model unless a transcription or a load holds it right now.
fn release_model_if_idle() -> bool {
    if LOADING.load(Ordering::SeqCst) {
        return false;
    }
    let Ok(mut current) = LOADED.try_lock() else { return false; };
    if current.is_none() {
        return false;
    }
    *current = None;
    publish_loaded(&current);
    if let Ok(mut last) = LAST_USED.lock() {
        *last = None;
    }
    true
}

/// Releases the local model and Silero VAD if no transcription is using them. Never
/// waits: a dictation holding either one keeps it. Returns whether anything was freed.
pub fn release_if_idle() -> bool {
    let model = release_model_if_idle();
    let detector = DETECTOR.try_lock().is_ok_and(|mut detector| detector.take().is_some());
    if detector {
        if let Ok(mut last) = DETECTOR_LAST_USED.lock() {
            *last = None;
        }
    }
    model || detector
}

/// Light mode or critical RAM: drop the model shortly after this transcription unless it
/// is used again first (the next chunk of the same take, or a new take that started).
fn schedule_unload_after_use() {
    let generation = USE_GENERATION.load(Ordering::SeqCst);
    let _ = std::thread::Builder::new()
        .name("whispera-asr-release".into())
        .spawn(move || {
            std::thread::sleep(UNLOAD_AFTER_USE_GRACE);
            if USE_GENERATION.load(Ordering::SeqCst) != generation || crate::memory_guard::take_in_progress() {
                return;
            }
            if release_model_if_idle() {
                crate::lifecycle::record("Local model unloaded after transcription (Light mode or critical RAM)");
            }
        });
}

fn touch_detector_used() {
    if let Ok(mut last) = DETECTOR_LAST_USED.lock() {
        *last = Some(Instant::now());
    }
}

/// Releases the loaded model after 2 minutes without local dictations and
/// the Silero VAD session after 90 s without speech checks; both after 45 s
/// in Light mode or when Windows is short of RAM.
/// The next shortcut press reloads them off the critical path or lazily.
fn ensure_idle_reaper() {
    static REAPER: Once = Once::new();
    REAPER.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("whispera-asr-idle".into())
            .spawn(|| loop {
                std::thread::sleep(Duration::from_secs(15));
                let holding = LAST_USED.lock().ok().and_then(|last| *last).is_some()
                    || DETECTOR_LAST_USED.lock().ok().and_then(|last| *last).is_some();
                let lean = holding && lean_now();
                let model_stale = LAST_USED
                    .lock()
                    .ok()
                    .and_then(|last| *last)
                    .is_some_and(|at| at.elapsed() >= idle_unload_after(lean));
                if model_stale {
                    if let Ok(mut current) = LOADED.try_lock() {
                        if current.is_some() {
                            *current = None;
                            publish_loaded(&current);
                        }
                        if let Ok(mut last) = LAST_USED.lock() {
                            *last = None;
                        }
                    }
                }
                let detector_stale = DETECTOR_LAST_USED
                    .lock()
                    .ok()
                    .and_then(|last| *last)
                    .is_some_and(|at| at.elapsed() >= detector_idle_unload_after(lean));
                if detector_stale {
                    if let Ok(mut detector) = DETECTOR.try_lock() {
                        if detector.is_some() {
                            *detector = None;
                        }
                        if let Ok(mut last) = DETECTOR_LAST_USED.lock() {
                            *last = None;
                        }
                    }
                }
            });
    });
}

fn install_state() -> std::sync::MutexGuard<'static, Install> {
    INSTALL.lock().unwrap_or_else(|e| e.into_inner())
}

fn loaded() -> std::sync::MutexGuard<'static, Option<LoadedModel>> {
    LOADED.lock().unwrap_or_else(|e| e.into_inner())
}

fn publish_loaded(current: &Option<LoadedModel>) {
    let info = current.as_ref().map(|m| (m.id.clone(), m.device.clone()));
    *LOADED_INFO.lock().unwrap_or_else(|e| e.into_inner()) = info;
}

pub fn install_busy() -> bool {
    matches!(install_state().phase.as_str(), "downloading" | "verifying")
}

/// Applies the `models_dir` setting. When it changes, a loaded model whose
/// file no longer resolves to the same path is released (VRAM/RAM and the
/// file handle on the old folder), instead of lingering for 10 minutes.
pub fn set_custom_models_dir(dir: &str) {
    let trimmed = dir.trim();
    let next = (!trimmed.is_empty()).then(|| PathBuf::from(trimmed));
    let changed = {
        let mut guard = CUSTOM_MODELS_DIR.write().unwrap_or_else(|e| e.into_inner());
        let changed = *guard != next;
        *guard = next;
        changed
    };
    if !changed {
        return;
    }
    // A dictation in progress keeps its model; `prepare` re-checks the path next time.
    if let Ok(mut current) = LOADED.try_lock() {
        let stale = current
            .as_ref()
            .is_some_and(|m| resolve_installed_model(&m.id).map_or(true, |r| r.path != m.path));
        if stale {
            *current = None;
            publish_loaded(&current);
        }
    }
}

fn configured_models_dir() -> String {
    CUSTOM_MODELS_DIR
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().map(|p| p.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

fn default_models_dir() -> Result<PathBuf, String> {
    let database = crate::profile::database_path()?;
    Ok(database.parent().ok_or("Perfil invalido")?.join("models"))
}

pub fn models_dir() -> Result<PathBuf, String> {
    if let Ok(guard) = CUSTOM_MODELS_DIR.read() {
        if let Some(custom) = guard.as_ref() {
            return Ok(custom.clone());
        }
    }
    default_models_dir()
}

/// Folders whose `custom-models.json` is consulted: the active one first, then
/// the default profile folder (mirrors the catalog fallback, so switching
/// `models_dir` does not orphan models imported before the switch).
fn manifest_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::with_capacity(2);
    for dir in [models_dir().ok(), default_models_dir().ok()].into_iter().flatten() {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

fn find_custom_entry(id: &str) -> Option<CustomModelEntry> {
    if !local_models_custom::is_custom_id(id) {
        return None;
    }
    manifest_dirs()
        .iter()
        .find_map(|dir| local_models_custom::find_entry(dir, id))
}

fn all_custom_entries() -> Vec<CustomModelEntry> {
    let mut seen = HashSet::new();
    manifest_dirs()
        .iter()
        .flat_map(|dir| local_models_custom::load_manifest(dir))
        .filter(|entry| seen.insert(entry.id.clone()))
        .collect()
}

fn existing_spec_path(spec: &Spec) -> Option<PathBuf> {
    if let Ok(dir) = models_dir() {
        let candidate = dir.join(spec.file);
        if std::fs::metadata(&candidate).is_ok_and(|m| m.len() == spec.bytes) {
            return Some(candidate);
        }
    }
    if let Ok(fallback) = default_models_dir() {
        let candidate = fallback.join(spec.file);
        if std::fs::metadata(&candidate).is_ok_and(|m| m.len() == spec.bytes) {
            return Some(candidate);
        }
    }
    None
}

// The download is verified before the rename, so a file at its final path with
// the pinned size is a complete, checked model.
pub fn installed(spec: &Spec) -> bool {
    let Some(path) = existing_spec_path(spec) else {
        return false;
    };
    if spec.architecture == "tinyasr" {
        return tinyasr_engine::companions_ready(&path, default_models_dir().ok().as_deref());
    }
    true
}

pub fn is_installed(id: &str) -> bool {
    if let Some(s) = spec(id) {
        return installed(s);
    }
    find_custom_entry(id).is_some_and(|e| local_models_custom::entry_file_ready(&e))
}

pub fn model_name(id: &str) -> String {
    if let Some(s) = spec(id) {
        return s.name.to_owned();
    }
    find_custom_entry(id)
        .map(|e| e.name)
        .unwrap_or_else(|| id.to_owned())
}

fn resolve_installed_model(id: &str) -> Result<ResolvedModel, String> {
    if let Some(s) = spec(id) {
        let path = existing_spec_path(s)
            .filter(|p| {
                s.architecture != "tinyasr"
                    || tinyasr_engine::companions_ready(p, default_models_dir().ok().as_deref())
            })
            .ok_or_else(|| {
                format!(
                    "Instalá el modelo local {} en Configuración › Transcripción",
                    s.name
                )
            })?;
        return Ok(ResolvedModel {
            id: s.id.to_owned(),
            architecture: s.architecture.to_owned(),
            path,
            language_hint: s.language_hint,
            locale_hint: s.locale_hint,
        });
    }
    if local_models_custom::is_custom_id(id) {
        let entry = find_custom_entry(id)
            .ok_or("El modelo propio seleccionado ya no está registrado")?;
        if !local_models_custom::entry_file_ready(&entry) {
            return Err(format!(
                "El archivo del modelo propio {} ya no existe o cambió en disco",
                entry.name
            ));
        }
        return Ok(ResolvedModel {
            id: entry.id,
            architecture: entry.architecture,
            path: PathBuf::from(entry.path),
            language_hint: entry.supports_language_hint,
            locale_hint: entry.variant.contains("nemotron"),
        });
    }
    Err("Modelo local desconocido".into())
}

pub fn status() -> Status {
    // Loads and dictations hold `LOADED` for seconds; read the published copy instead.
    let (loaded, device) = LOADED_INFO
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default();
    let dir = models_dir().ok();
    let mut models: Vec<ModelStatus> = MODELS
        .iter()
        .map(|m| ModelStatus {
            id: m.id.to_owned(),
            name: m.name.to_owned(),
            description: m.description.to_owned(),
            bytes: m.bytes,
            installed: installed(m),
            architecture: m.architecture.to_owned(),
            source: "catalog".into(),
            languages: m.languages.iter().map(|s| (*s).to_owned()).collect(),
            supports_vocabulary: m.supports_vocabulary,
            supports_streaming: m.supports_streaming,
            origin: None,
        })
        .collect();
    {
        for custom in all_custom_entries() {
            let ready = local_models_custom::entry_file_ready(&custom);
            let desc = match (&custom.source[..], &custom.origin) {
                ("huggingface", Some(origin)) => {
                    format!("Caché Hugging Face ({origin}) · {}", custom.architecture)
                }
                (_, Some(origin)) => format!("Importado ({origin}) · {}", custom.architecture),
                _ => format!("Modelo propio · {}", custom.architecture),
            };
            models.push(ModelStatus {
                id: custom.id,
                name: custom.name,
                description: desc,
                bytes: custom.bytes,
                installed: ready,
                architecture: custom.architecture,
                source: custom.source,
                languages: custom.languages,
                supports_vocabulary: custom.supports_vocabulary,
                supports_streaming: custom.supports_streaming,
                origin: custom.origin,
            });
        }
    }
    Status {
        models,
        install: install_state().clone(),
        device,
        loaded,
        error: LOAD_ERROR.lock().map(|e| e.clone()).unwrap_or_default(),
        models_dir: dir
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
        custom_models_dir: configured_models_dir(),
        loading: LOADING.load(Ordering::SeqCst),
    }
}

pub async fn install(id: String) -> Result<(), String> {
    let spec = spec(&id).ok_or("Modelo local desconocido")?;
    let total = if spec.architecture == "tinyasr" {
        models_dir()
            .ok()
            .and_then(|dir| tinyasr_engine::pending_download_bytes(spec.id, &dir))
            .filter(|&b| b > 0)
            .unwrap_or(spec.bytes)
    } else {
        spec.bytes
    };
    {
        let mut state = install_state();
        if matches!(state.phase.as_str(), "downloading" | "verifying") {
            return Err("Ya se está descargando un modelo".into());
        }
        *state = Install {
            phase: "downloading".into(),
            model: id.clone(),
            total,
            ..Default::default()
        };
    }
    CANCEL.store(false, Ordering::SeqCst);
    let result = match models_dir() {
        Ok(dir) if spec.architecture == "tinyasr" => {
            tinyasr_engine::download_pack(
                spec.id,
                &dir,
                &|| CANCEL.load(Ordering::SeqCst),
                &|downloaded, phase| {
                    let mut st = install_state();
                    st.downloaded = downloaded;
                    st.phase = phase.to_owned();
                },
            )
            .await
        }
        Ok(dir) => download(spec, &dir, true).await,
        Err(e) => Err(e),
    };
    let mut state = install_state();
    match &result {
        Ok(()) => *state = Install::default(),
        Err(e) => {
            state.phase = if CANCEL.load(Ordering::SeqCst) {
                String::new()
            } else {
                "error".into()
            };
            state.error = if CANCEL.load(Ordering::SeqCst) {
                String::new()
            } else {
                e.clone()
            };
        }
    }
    result
}

pub fn cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

pub fn remove(id: &str) -> Result<(), String> {
    {
        let mut current = loaded();
        if current.as_ref().is_some_and(|m| m.id == id) {
            *current = None;
            publish_loaded(&current);
        }
    }
    if local_models_custom::is_custom_id(id) {
        for dir in manifest_dirs() {
            if local_models_custom::remove_custom(&dir, id)? {
                return Ok(());
            }
        }
        return Err("Modelo propio no encontrado".into());
    }
    let spec = spec(id).ok_or("Modelo local desconocido")?;
    for dir in manifest_dirs() {
        let path = dir.join(spec.file);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("No se pudo borrar el modelo: {e}")),
        }
        if spec.architecture == "tinyasr" {
            tinyasr_engine::cleanup_companions_if_unused(&dir);
        }
    }
    Ok(())
}

pub fn import_custom_model(path: &Path, name: Option<&str>) -> Result<CustomModelEntry, String> {
    local_models_custom::import_from_disk(&models_dir()?, path, name)
}

pub fn scan_hf_models() -> Result<Vec<HfFoundModel>, String> {
    let dir = models_dir()?;
    let mut found = local_models_custom::scan_hf_cache(&dir);
    // Models linked while another folder was active are also already imported.
    let linked: HashSet<PathBuf> = all_custom_entries()
        .into_iter()
        .map(|e| {
            let path = PathBuf::from(e.path);
            path.canonicalize().unwrap_or(path)
        })
        .collect();
    for item in &mut found {
        let path = PathBuf::from(&item.path);
        if linked.contains(&path.canonicalize().unwrap_or(path)) {
            item.already_imported = true;
        }
    }
    Ok(found)
}

pub fn import_hf_model(path: &Path, name: Option<&str>) -> Result<CustomModelEntry, String> {
    local_models_custom::import_from_hf_cache(&models_dir()?, path, name)
}

async fn download(spec: &Spec, dir: &Path, report: bool) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let target = dir.join(spec.file);
    let partial = dir.join(format!("{}.part", spec.file));
    let client = reqwest::Client::builder()
        .user_agent("Whispera")
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    let url = format!(
        "https://huggingface.co/{}/resolve/{}/{}",
        spec.repository, spec.revision, spec.file
    );
    let mut response = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("No se pudo conectar con Hugging Face: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Descarga rechazada: {e}"))?;
    let mut file = std::fs::File::create(&partial).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut downloaded = 0u64;
    let mut reported = Instant::now();
    let outcome: Result<(), String> = async {
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| format!("La descarga se cortó: {e}"))?
        {
            if report && CANCEL.load(Ordering::SeqCst) {
                return Err("Descarga cancelada".into());
            }
            downloaded += chunk.len() as u64;
            if downloaded > spec.bytes {
                return Err("El archivo descargado es más grande de lo esperado".into());
            }
            hasher.update(&chunk);
            file.write_all(&chunk)
                .map_err(|e| format!("No se pudo guardar el modelo: {e}"))?;
            if report && reported.elapsed() > Duration::from_millis(200) {
                install_state().downloaded = downloaded;
                reported = Instant::now();
            }
        }
        if report {
            install_state().phase = "verifying".into();
        }
        file.flush().map_err(|e| e.to_string())?;
        let digest: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if downloaded != spec.bytes || digest != spec.sha256 {
            return Err("El modelo descargado no pasó la verificación de integridad".into());
        }
        Ok(())
    }
    .await;
    drop(file);
    if let Err(e) = outcome {
        let _ = std::fs::remove_file(&partial);
        return Err(e);
    }
    std::fs::rename(&partial, &target).map_err(|e| e.to_string())
}

pub(crate) fn ensure_backends_ready() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        transcribe_cpp::disable_logging();
        // On Windows, vulkan-1.dll is delay-loaded. If the system has no Vulkan
        // loader, restrict ggml's backend mask to CPU before the first device scan
        // so Silero VAD (CPU) and CPU fallback never touch missing vulkan-1.dll.
        #[cfg(windows)]
        if !vulkan_available() {
            let _ = transcribe_cpp::init_backends_with(
                None::<&Path>,
                transcribe_cpp::BackendMask::CPU,
            );
        }
    });
}

fn session_threads() -> i32 {
    std::thread::available_parallelism()
        .map(|n| (n.get() / 2).clamp(2, 6) as i32)
        .unwrap_or(4)
}

/// transcribe.cpp rejects the entire run when a vocabulary/prompt string holds
/// a NUL byte or a control-token literal (`<|endoftext|>`, `[BLANK]`...), so a
/// single odd dictionary entry would break every local dictation.
fn safe_prompting_text(text: &str) -> bool {
    if text.contains('\0') {
        return false;
    }
    for (open, close) in [('<', '>'), ('[', ']')] {
        let mut rest = text;
        while let Some(start) = rest.find(open) {
            let after = &rest[start + open.len_utf8()..];
            match after.find(close) {
                Some(end) if end + 2 <= 48 => return false,
                _ => rest = after,
            }
        }
    }
    true
}

fn dictionary_vocabulary(rules: &[Rule]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut terms = Vec::new();
    let mut active: Vec<&Rule> = rules
        .iter()
        .filter(|r| r.enabled && !r.target.trim().is_empty() && safe_prompting_text(r.target.trim()))
        .collect();
    active.sort_by_key(|r| std::cmp::Reverse(r.source.len()));
    for r in active {
        let term = r.target.trim();
        let key = term.to_lowercase();
        if seen.insert(key) {
            terms.push(term.to_owned());
            if terms.len() >= 64 {
                break;
            }
        }
    }
    terms
}

fn build_run_options(
    architecture: &str,
    language: Option<String>,
    supports_vocabulary: bool,
    supports_context_prompt: bool,
    rules: &[Rule],
) -> RunOptions {
    let mut opts = RunOptions {
        language,
        timestamps: TimestampKind::None,
        ..Default::default()
    };
    if architecture == "whisper" {
        opts.family = Some(RunExtension::Whisper(WhisperRunOptions {
            temperature: Some(0.0),
            temperature_inc: Some(0.0),
            ..Default::default()
        }));
    }
    if !rules.is_empty() {
        if supports_vocabulary {
            opts.vocabulary = dictionary_vocabulary(rules);
        } else if supports_context_prompt {
            let safe: Vec<Rule> = rules
                .iter()
                .filter(|r| safe_prompting_text(r.target.trim()))
                .cloned()
                .collect();
            if safe.iter().any(|r| r.enabled && !r.target.trim().is_empty()) {
                opts.prompt = Some(crate::groq::prompt(&safe));
            }
        }
    }
    opts
}

fn preferred_gpu_devices() -> Vec<(Backend, Device)> {
    // On Intel Macs, pre-Apple7 Metal GPUs lack simdgroup matmul and produce
    // garbage if forced explicitly; let Backend::Auto filter them safely.
    #[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
    {
        Vec::new()
    }
    #[cfg(not(all(target_os = "macos", not(target_arch = "aarch64"))))]
    {
        let mut candidates: Vec<(u8, u64, Backend, Device)> = Vec::new();
        for dev in transcribe_cpp::devices() {
            if matches!(dev.device_type, DeviceType::Cpu | DeviceType::Accel) {
                continue;
            }
            let dev_key = crate::gpu_health::device_key(&dev.description, &dev.kind);
            if crate::gpu_health::is_blocked(&dev_key) {
                continue;
            }
            let backend = match dev.kind.as_str() {
                #[cfg(not(target_os = "macos"))]
                "vulkan" => Backend::Vulkan,
                #[cfg(target_os = "macos")]
                "metal" => Backend::Metal,
                "cuda" => Backend::Cuda,
                "rocm" => Backend::Rocm,
                _ => continue,
            };
            let preferred_kind = match dev.kind.as_str() {
                #[cfg(not(target_os = "macos"))]
                "vulkan" => true,
                #[cfg(target_os = "macos")]
                "metal" => true,
                _ => false,
            };
            // Strict priority: discrete GPU (Vulkan/Metal) > other discrete GPU >
            // integrated GPU (Vulkan/Metal) > other iGPU > any remaining GPU.
            let rank = match (dev.device_type, preferred_kind) {
                (DeviceType::Gpu, true) => 0,
                (DeviceType::Gpu, false) => 1,
                (DeviceType::Igpu, true) => 2,
                (DeviceType::Igpu, false) => 3,
                (_, true) => 4,
                (_, false) => 5,
            };
            candidates.push((rank, dev.memory_total, backend, dev));
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
        candidates
            .into_iter()
            .map(|(_, _, backend, dev)| (backend, dev))
            .collect()
    }
}

fn load_best_model(path: &Path) -> Result<Model, String> {
    ensure_backends_ready();
    let mut last_error = None;
    for (backend, device) in preferred_gpu_devices() {
        let dev_key = crate::gpu_health::device_key(&device.description, &device.kind);
        let options = ModelOptions {
            backend,
            device: Some(device),
            ..Default::default()
        };
        match Model::load_with(path, &options) {
            Ok(model) => return Ok(model),
            Err(e) => {
                if crate::gpu_health::is_device_fault(&e) {
                    crate::gpu_health::record_failure(&dev_key, &e.to_string());
                }
                last_error = Some(e);
            }
        }
    }
    match Model::load_with(
        path,
        &ModelOptions {
            backend: Backend::Auto,
            ..Default::default()
        },
    ) {
        Ok(model) => Ok(model),
        Err(auto_err) => Model::load_with(
            path,
            &ModelOptions {
                backend: Backend::Cpu,
                ..Default::default()
            },
        )
        .map_err(|cpu_err| {
            let detail = last_error.unwrap_or(auto_err);
            format!("No se pudo cargar el modelo local: {detail} (CPU: {cpu_err})")
        }),
    }
}

fn describe_device(model: &Model) -> String {
    match model.device() {
        Ok(d) => {
            let tier = match d.device_type {
                DeviceType::Gpu => "GPU",
                DeviceType::Igpu => "iGPU",
                DeviceType::Cpu => "CPU",
                DeviceType::Accel => "Accel",
                DeviceType::Unknown => "",
            };
            if tier.is_empty() || d.kind.eq_ignore_ascii_case(tier) {
                format!("{} ({})", d.description, d.kind)
            } else {
                format!("{} ({}, {})", d.description, d.kind, tier)
            }
        }
        Err(_) => model.backend(),
    }
}

/// Loads (or reuses) the selected model and its persistent inference session.
/// The first GPU run per process compiles shaders; reloads after idle skip warmup.
pub fn prepare(id: &str) -> Result<(), String> {
    let resolved = resolve_installed_model(id)?;
    let mut current = loaded();
    if current
        .as_ref()
        .is_some_and(|m| m.id == resolved.id && m.path == resolved.path)
    {
        touch_last_used();
        return Ok(());
    }
    *current = None;
    publish_loaded(&current);
    struct Loading;
    impl Drop for Loading {
        fn drop(&mut self) {
            LOADING.store(false, Ordering::SeqCst);
        }
    }
    LOADING.store(true, Ordering::SeqCst);
    let _loading = Loading;
    if resolved.architecture == "tinyasr" {
        let tiny = tinyasr_engine::LoadedTinyAsr::load(
            &resolved.path,
            default_models_dir().ok().as_deref(),
            tinyasr_engine::tinyasr_threads(),
        )?;
        let device = tiny.device.clone();
        let languages = tiny.languages();
        *current = Some(LoadedModel {
            id: resolved.id,
            path: resolved.path,
            languages,
            architecture: "tinyasr".into(),
            supports_vocabulary: true,
            supports_context_prompt: false,
            supports_streaming: true,
            is_gpu: false,
            device_key: None,
            backend: LoadedBackend::TinyAsr(tiny),
            device,
            max_audio_ms: 0,
        });
        publish_loaded(&current);
        touch_last_used();
        ensure_idle_reaper();
        return Ok(());
    }
    let model = load_best_model(&resolved.path)?;
    let device = describe_device(&model);
    let arch = {
        let reported = model.arch();
        if reported.is_empty() {
            resolved.architecture.clone()
        } else {
            reported
        }
    };
    let supports_vocabulary = model.supports(Feature::Vocabulary);
    let supports_context_prompt = model.supports(Feature::ContextPrompt);
    let (max_audio_ms, languages, supports_streaming) = model
        .capabilities()
        .map(|c| (c.max_audio_ms, c.languages, c.supports_streaming))
        .unwrap_or_default();
    let mut session = model
        .session_with(&SessionOptions {
            n_threads: session_threads(),
            ..Default::default()
        })
        .map_err(|e| format!("No se pudo iniciar la sesión local: {e}"))?;
    // Compile GPU pipelines once per process per model, with minimal non-fallback options.
    let (is_gpu, device_key) = match model.device() {
        Ok(d) => {
            let gpu = matches!(d.device_type, DeviceType::Gpu | DeviceType::Igpu);
            let key = gpu.then(|| crate::gpu_health::device_key(&d.description, &d.kind));
            (gpu, key)
        }
        Err(_) => (!model.backend().eq_ignore_ascii_case("cpu"), None),
    };
    let needs_warmup = is_gpu
        && warmed_models()
            .lock()
            .map(|set| !set.contains(&resolved.id))
            .unwrap_or(false);
    if needs_warmup {
        let warmup_lang = language_for("en", resolved.language_hint, resolved.locale_hint, &languages);
        let warmup_opts = build_run_options(&arch, warmup_lang, false, false, &[]);
        let _ = session.run(&vec![0.0; 16_000], &warmup_opts);
        if let Ok(mut set) = warmed_models().lock() {
            set.insert(resolved.id.clone());
        }
    }
    *current = Some(LoadedModel {
        id: resolved.id,
        path: resolved.path,
        languages,
        architecture: arch,
        supports_vocabulary,
        supports_context_prompt,
        supports_streaming,
        is_gpu,
        device_key,
        backend: LoadedBackend::TranscribeCpp {
            session,
            _model: model,
        },
        device,
        max_audio_ms,
    });
    publish_loaded(&current);
    touch_last_used();
    ensure_idle_reaper();
    Ok(())
}

// vulkan-1.dll is delay-loaded (build.rs); probe once without leaking the module handle.
#[cfg(windows)]
fn vulkan_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        use windows::{
            core::w,
            Win32::{Foundation::FreeLibrary, System::LibraryLoader::LoadLibraryW},
        };
        unsafe {
            match LoadLibraryW(w!("vulkan-1.dll")) {
                Ok(module) => {
                    let _ = FreeLibrary(module);
                    true
                }
                Err(_) => false,
            }
        }
    })
}

/// Warms the model off the dictation path; errors surface when transcribing.
/// A speculative preload (not part of a dictation starting) is skipped in Light mode,
/// under low RAM, or when the model would take more than 65% of the free RAM.
pub fn preload(settings: &Settings) {
    if settings.transcription_engine != "local" {
        return;
    }
    // A dictation starting holds the engine gate: decide that first, without disk access.
    let speculative = !crate::memory_guard::dictation_requested();
    if speculative {
        let model_bytes = resolve_installed_model(&settings.local_model)
            .ok()
            .and_then(|model| std::fs::metadata(&model.path).ok())
            .map(|metadata| metadata.len());
        let decision = preload_decision(
            true,
            settings.low_memory_mode || LOW_MEMORY_MODE.load(Ordering::SeqCst),
            crate::memory_guard::is_low_memory(),
            model_bytes,
            crate::memory_guard::available_mb(),
        );
        if let Some(message) = decision.message() {
            note_preload_skip(&message);
            return;
        }
    }
    let id = settings.local_model.clone();
    std::thread::spawn(move || {
        let result = prepare(&id);
        if let Ok(mut error) = LOAD_ERROR.lock() {
            *error = result.err().unwrap_or_default();
        }
    });
}

/// Silero VAD, as Hex uses it: models invent "Gracias" or "Ss." for clicks,
/// bumps and room noise, so audio it hears no speech in is never transcribed.
const SPEECH_DETECTOR: Spec = Spec {
    id: "silero-vad",
    name: "Detector de voz",
    description: "",
    architecture: "silero_vad",
    file: "silero-vad-v6.2-F32.gguf",
    repository: "handy-computer/silero-vad-v6.2-gguf",
    revision: "a9b2d61c20ae4ddf3644edb34969e8185a485448",
    bytes: 1_241_056,
    sha256: "0d871a800c420fdd5d1b17a3aea4296d1c39608f0ff4a9295eb76457eb1c88e6",
    language_hint: false,
    locale_hint: false,
    supports_vocabulary: false,
    supports_streaming: false,
    languages: &[],
};
static DETECTOR: Mutex<Option<VadSession>> = Mutex::new(None);

/// Downloads (1.2 MB, once) the speech detector off the dictation path without
/// loading it into RAM or probing Vulkan at startup; it loads lazily on first dictation.
pub async fn prepare_speech_detector() {
    static DOWNLOAD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let Ok(_download) = DOWNLOAD.try_lock() else {
        return;
    };
    // Retry transient network errors, then stop waking up in the background.
    for delay in [5, 30, 120] {
        if installed(&SPEECH_DETECTOR) {
            return;
        }
        tokio::time::sleep(Duration::from_secs(delay)).await;
        // The detector is app-internal: keep it in the profile folder so a
        // `models_dir` change never leaves dictation without voice detection.
        let Ok(dir) = default_models_dir() else {
            return;
        };
        if installed(&SPEECH_DETECTOR) || download(&SPEECH_DETECTOR, &dir, false).await.is_ok() {
            return;
        }
    }
}

pub(crate) fn speech_detector_ready() -> bool {
    !cfg!(test) && installed(&SPEECH_DETECTOR)
}

/// Whether 16 kHz mono audio holds speech; `None` while the detector is
/// unavailable, in which case callers keep their level-based check.
fn speech_in(pcm: &[f32]) -> Option<bool> {
    let mut detector = DETECTOR.lock().unwrap_or_else(|e| e.into_inner());
    if detector.is_none() {
        let path = existing_spec_path(&SPEECH_DETECTOR)?;
        ensure_backends_ready();
        let model = Model::load_with(
            path,
            &ModelOptions {
                backend: Backend::Cpu,
                ..Default::default()
            },
        )
        .ok()?;
        *detector = Some(model.vad_session_with(&VadSessionOptions { n_threads: 2 }).ok()?);
        ensure_idle_reaper();
    }
    touch_detector_used();
    // Hex's tuning: 0.4 still hears a whisper at -43 dBFS; 160 ms keeps a short
    // "Ok" and rejects clicks, keys and bumps.
    let options = VadOptions {
        threshold: 0.4,
        min_speech_ms: 160,
        ..Default::default()
    };
    let result = detector
        .as_mut()?
        .run(pcm, &options)
        .ok()
        .map(|result| !result.segments.is_empty());
    touch_detector_used();
    result
}

pub(crate) fn speech_in_pcm(pcm: &[f32]) -> Option<bool> {
    if cfg!(test) {
        return None;
    }
    speech_in(pcm)
}

pub fn contains_speech(wav: &[u8]) -> Option<bool> {
    // Unit tests must not depend on a detector installed in this machine's profile.
    if cfg!(test) {
        return None;
    }
    speech_in(&pcm_16k(wav).ok()?)
}

pub fn transcribe(path: &Path, settings: &Settings, rules: &[Rule]) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    transcribe_bytes(&bytes, settings, rules)
}

pub fn transcribe_bytes(
    bytes: &[u8],
    settings: &Settings,
    rules: &[Rule],
) -> Result<String, String> {
    let resolved = resolve_installed_model(&settings.local_model)?;
    let mut pcm = pcm_16k(bytes)?;
    if pcm.len() < 1_600 {
        return Ok(String::new());
    }
    if resolved.architecture == "tinyasr" {
        prepare(&resolved.id)?;
        let (models, lid) = {
            let current = loaded();
            let entry = current.as_ref().ok_or("El modelo local no está cargado")?;
            let LoadedBackend::TinyAsr(ref tiny) = entry.backend else {
                return Err("El modelo local cargado no coincide con TinyASR".into());
            };
            let needs_lid = tinyasr_engine::match_supported_lang(
                &settings.language,
                &tiny.models.langs(),
            )
            .is_none();
            let lid = if needs_lid { tiny.lid() } else { None };
            (Arc::clone(&tiny.models), lid)
        };
        crate::trace::mark("local: modelo listo");
        let vocab = dictionary_vocabulary(rules);
        let raw = tinyasr_engine::transcribe_pcm(
            &models,
            lid.as_deref(),
            &pcm,
            &settings.language,
            &vocab,
        )?;
        touch_last_used();
        if unload_after_use(
            settings.low_memory_mode || LOW_MEMORY_MODE.load(Ordering::SeqCst),
            crate::memory_guard::available_mb(),
        ) {
            schedule_unload_after_use();
        }
        let joined = crate::local_cleanup::clean_transcript(
            &raw,
            &vocab,
            settings.spoken_formatting,
        );
        return Ok(joined);
    }
    let speech = speech_in(&pcm);
    crate::trace::mark("local: voz detectada");
    if speech == Some(false) {
        return Ok(String::new());
    }
    // Most models drop the last word of a take ending right at release and garble
    // very short takes without surrounding silence. Whisper already zero-pads to 30 s.
    if resolved.architecture != "whisper" {
        let pad = 8_000usize.max(24_000usize.saturating_sub(pcm.len()) / 2);
        let mut padded = Vec::with_capacity(pcm.len() + pad * 2);
        padded.resize(pad, 0.0);
        padded.extend_from_slice(&pcm);
        padded.resize(padded.len() + pad, 0.0);
        pcm = padded;
    }
    prepare(&resolved.id)?;
    let mut current = loaded();
    // Separates waiting for a (re)load from inference in the dictation trace.
    crate::trace::mark("local: modelo listo");
    let entry = current.as_mut().ok_or("El modelo local no está cargado")?;
    let language = language_for(
        &settings.language,
        resolved.language_hint,
        resolved.locale_hint,
        &entry.languages,
    );
    let options = build_run_options(
        &entry.architecture,
        language,
        entry.supports_vocabulary,
        entry.supports_context_prompt,
        rules,
    );
    let mut limit = entry.max_audio_ms;
    if matches!(entry.architecture.as_str(), "cohere_v2" | "cohere_asr")
        && (limit <= 0 || limit > COHERE_MAX_CHUNK_MS)
    {
        limit = COHERE_MAX_CHUNK_MS;
    }
    // Models with a window (Whisper: 30 s, Cohere: 35 s) split at natural pauses so words
    // are never cut in half, unless the user chose fixed windows (`smart_pause_chunking`).
    let chunk = if limit > 0 {
        (limit as usize * 16).max(16_000)
    } else {
        pcm.len()
    };
    let ranges = chunk_plan(&pcm, chunk, limit > 0, settings.smart_pause_chunking);
    let mut texts = vec![];
    for range in ranges {
        let part = &pcm[range];
        let result = {
            let LoadedBackend::TranscribeCpp { ref mut session, .. } = entry.backend else {
                return Err("Backend local inesperado".into());
            };
            match session.run(part, &options) {
                Ok(result) => Ok(result),
                // A dictionary term the model refuses must not cost the dictation.
                Err(_) if !options.vocabulary.is_empty() || options.prompt.is_some() => {
                    let plain = RunOptions {
                        vocabulary: Vec::new(),
                        prompt: None,
                        ..options.clone()
                    };
                    session.run(part, &plain)
                }
                Err(e) => Err(e),
            }
        };
        let text = match result {
            Ok(r) => r.text,
            // The decode stopped early (budget or a repetition loop): keep what
            // it produced instead of losing the whole dictation.
            Err(
                transcribe_cpp::Error::OutputTruncated { partial: Some(p), .. }
                | transcribe_cpp::Error::OutputRepetition { partial: Some(p), .. },
            ) => p.text,
            Err(e) => {
                // Only a real device fault blocks the GPU and drops the model;
                // OOM, unsupported requests or cancellations keep both.
                if crate::gpu_health::is_device_fault(&e) {
                    if let Some(key) = entry.device_key.as_deref() {
                        crate::gpu_health::record_failure(key, &e.to_string());
                    }
                    *current = None;
                    publish_loaded(&current);
                }
                return Err(format!("Falló la transcripción local: {e}"));
            }
        };
        let text = text.trim();
        if !text.is_empty() {
            texts.push(text.to_owned());
        }
    }
    touch_last_used();
    drop(current);
    if unload_after_use(
        settings.low_memory_mode || LOW_MEMORY_MODE.load(Ordering::SeqCst),
        crate::memory_guard::available_mb(),
    ) {
        schedule_unload_after_use();
    }
    let vocab = dictionary_vocabulary(rules);
    let joined = crate::local_cleanup::clean_transcript(
        &texts.join(" "),
        &vocab,
        settings.spoken_formatting,
    );
    // Skip redundant WAV re-parse when Silero VAD already confirmed real speech.
    if speech == Some(true) {
        Ok(joined)
    } else {
        Ok(crate::groq::drop_phantom(&joined, bytes))
    }
}

/// Whether `model_id` advertises real-time streaming support (e.g. Nemotron 3.5 ASR,
/// Parakeet Unified English, or a custom streaming GGUF).
pub fn supports_live_stream(model_id: &str) -> bool {
    if let Some(s) = spec(model_id) {
        return s.supports_streaming;
    }
    find_custom_entry(model_id).is_some_and(|e| e.supports_streaming)
}

/// Live local GPU streaming handle for one dictation session.
/// Tails `<session_dir>/audio.pcm` while the user speaks, feeds 16 kHz chunks
/// into `transcribe_cpp::Stream`, and emits partial text updates. On finish,
/// returns `Some(text)` when streaming succeeded or `None` so the caller can
/// fall back seamlessly to whole-clip transcription.
pub struct LiveLocalStream {
    stop: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<Option<String>>>,
}

impl LiveLocalStream {
    /// `still_active` reports whether the dictation is still recording or paused;
    /// once it stays false for `ORPHAN_GRACE` without `finish`/`abort` (e.g. the
    /// stop path failed before reaching transcription), the worker ends on its
    /// own so it never keeps the loaded model locked.
    pub fn start(
        session_dir: PathBuf,
        settings: Settings,
        rules: Vec<Rule>,
        on_partial: impl Fn(String) + Send + 'static,
        still_active: impl Fn() -> bool + Send + 'static,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let cancel_flag = cancel.clone();
        let worker = std::thread::Builder::new()
            .name("whispera-local-stream".into())
            .spawn(move || {
                run_live_stream(
                    session_dir,
                    settings,
                    rules,
                    stop_flag,
                    cancel_flag,
                    on_partial,
                    still_active,
                )
            })
            .ok();
        Self {
            stop,
            cancel,
            worker,
        }
    }

    /// Cancels without waiting: the worker may still be loading the model (seconds),
    /// and cancel/save run under the engine gate. It notices the flag within one
    /// poll and releases the model lock by itself.
    pub fn abort(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.stop.store(true, Ordering::SeqCst);
        drop(self.worker.take());
    }

    pub fn finish(&mut self) -> Option<String> {
        self.stop.store(true, Ordering::SeqCst);
        self.worker.take().and_then(|h| h.join().ok().flatten())
    }
}

impl Drop for LiveLocalStream {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.stop.store(true, Ordering::SeqCst);
    }
}

const ORPHAN_GRACE: Duration = Duration::from_secs(8);

/// Input samples per resampler period (`rate / gcd(rate, 16 kHz)`): feeding
/// whole periods keeps every chunk on the same output phase instead of
/// dropping the remainder samples of each read (audible drift over a take).
fn resample_period(rate: u32) -> usize {
    if rate == 0 {
        return 1;
    }
    (u64::from(rate) / gcd_u64(u64::from(rate), 16_000)).max(1) as usize
}

/// Bytes of 16-bit mono PCM to consume now: whole resampler periods while the
/// take is running, everything (even-aligned) once it stopped.
fn stream_read_len(available: u64, rate: u32, stopping: bool) -> usize {
    let even = (available as usize) & !1;
    if stopping {
        return even;
    }
    let period_bytes = resample_period(rate) * 2;
    even / period_bytes * period_bytes
}

#[allow(clippy::too_many_arguments)]
fn run_live_stream(
    session_dir: PathBuf,
    settings: Settings,
    rules: Vec<Rule>,
    stop: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    on_partial: impl Fn(String),
    still_active: impl Fn() -> bool,
) -> Option<String> {
    if !supports_live_stream(&settings.local_model) {
        return None;
    }
    let resolved = resolve_installed_model(&settings.local_model).ok()?;
    prepare(&resolved.id).ok()?;

    if resolved.architecture == "tinyasr" {
        let (models, lid) = {
            let current = loaded();
            let entry = current.as_ref()?;
            if entry.id != resolved.id {
                return None;
            }
            let LoadedBackend::TinyAsr(ref tiny) = entry.backend else {
                return None;
            };
            let needs_lid = tinyasr_engine::match_supported_lang(
                &settings.language,
                &tiny.models.langs(),
            )
            .is_none();
            let lid = if needs_lid { tiny.lid() } else { None };
            (Arc::clone(&tiny.models), lid)
        };
        let vocab = dictionary_vocabulary(&rules);
        let low_memory = settings.low_memory_mode;
        let out = tinyasr_engine::run_live_stream(
            models,
            lid,
            session_dir,
            settings,
            rules,
            vocab,
            stop,
            cancel,
            ORPHAN_GRACE,
            on_partial,
            still_active,
        );
        touch_last_used();
        if unload_after_use(
            low_memory || LOW_MEMORY_MODE.load(Ordering::SeqCst),
            crate::memory_guard::available_mb(),
        ) {
            schedule_unload_after_use();
        }
        return out;
    }

    // Wait briefly for `session.json` and `audio.pcm` to appear.
    let manifest_path = session_dir.join("session.json");
    let pcm_path = session_dir.join("audio.pcm");
    let wait_until = Instant::now() + Duration::from_secs(2);
    let sample_rate = loop {
        if cancel.load(Ordering::SeqCst) {
            return None;
        }
        if let Ok(raw) = std::fs::read(&manifest_path) {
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

    let mut current = loaded();
    let entry = current.as_mut()?;
    // Streaming is only enabled on GPU devices, matching Hex's policy.
    if !entry.is_gpu || !entry.supports_streaming || entry.id != resolved.id {
        return None;
    }
    let language = language_for(
        &settings.language,
        resolved.language_hint,
        resolved.locale_hint,
        &entry.languages,
    );
    let options = build_run_options(
        &entry.architecture,
        language,
        entry.supports_vocabulary,
        entry.supports_context_prompt,
        &rules,
    );
    let mut stream = {
        let LoadedBackend::TranscribeCpp { ref mut session, .. } = entry.backend else {
            return None;
        };
        match session.stream(&options, &StreamOptions::default()) {
            Ok(s) => s,
            Err(_) => return None,
        }
    };

    let mut offset = 0u64;
    let mut fed_samples = 0usize;
    let mut last_partial = String::new();
    let min_bytes = ((sample_rate as usize) / 6).max(1600) * 2; // ~166 ms of i16 mono
    let mut read_buf = Vec::with_capacity(min_bytes * 2);
    let mut inactive_since: Option<Instant> = None;

    loop {
        if cancel.load(Ordering::SeqCst) {
            stream.reset();
            return None;
        }
        let stopping = stop.load(Ordering::SeqCst);
        if !stopping {
            if still_active() {
                inactive_since = None;
            } else if inactive_since.get_or_insert_with(Instant::now).elapsed() >= ORPHAN_GRACE {
                stream.reset();
                return None;
            }
        }
        let mut stop_read_failed = false;
        match std::fs::metadata(&pcm_path) {
            Ok(meta) => {
                let available =
                    stream_read_len(meta.len().saturating_sub(offset), sample_rate, stopping);
                if available >= min_bytes || (stopping && available >= 2) {
                    let mut complete = false;
                    if let Ok(mut file) = std::fs::File::open(&pcm_path) {
                        use std::io::{Read, Seek, SeekFrom};
                        if file.seek(SeekFrom::Start(offset)).is_ok() {
                            read_buf.resize(available, 0);
                            if file.read_exact(&mut read_buf).is_ok() {
                                complete = true;
                            }
                        }
                    }
                    if complete {
                        offset += available as u64;
                        let pcm_16k = resample_le_i16_mono_to_16k(&read_buf, sample_rate);
                        if !pcm_16k.is_empty() {
                            fed_samples += pcm_16k.len();
                            match stream.feed(&pcm_16k) {
                                Ok(update) => {
                                    if update.result_changed {
                                        let text = stream.text().full.trim().to_owned();
                                        if !text.is_empty() && text != last_partial {
                                            last_partial = text.clone();
                                            on_partial(text);
                                        }
                                    }
                                }
                                Err(_) => {
                                    stream.reset();
                                    return None;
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
                stream.reset();
                return None;
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }

    if cancel.load(Ordering::SeqCst) || fed_samples < 1_600 {
        stream.reset();
        return None;
    }
    // A quiet tail lets the model emit the last word when release cuts speech.
    for _ in 0..2 {
        if stream.feed(&[0.0f32; 4_000]).is_err() {
            stream.reset();
            return None;
        }
    }
    if stream.finalize().is_err() {
        stream.reset();
        return None;
    }
    let raw = stream.text().full;
    drop(stream);
    touch_last_used();
    let vocab = dictionary_vocabulary(&rules);
    let cleaned = crate::local_cleanup::clean_transcript(&raw, &vocab, settings.spoken_formatting);
    (!cleaned.trim().is_empty()).then_some(cleaned)
}

const MIN_SAMPLE_RATE: u32 = 8_000;
const MAX_SAMPLE_RATE: u32 = 192_000;

/// Sample rates the resamplers accept. Anything outside this range would make the
/// output or the polyphase tables grow unbounded on crafted WAV headers.
fn valid_sample_rate(rate: u32) -> bool {
    (MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&rate)
}

/// Extracts `(sample_rate, pcm_le_bytes)` directly from a standard 16-bit mono PCM WAV
/// without allocating or invoking `hound`, returning `None` for other formats.
pub(crate) fn pcm16_mono_slice(bytes: &[u8]) -> Option<(u32, &[u8])> {
    if bytes.get(..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        return None;
    }
    let mut offset = 12usize;
    let mut rate = None;
    while offset.checked_add(8)? <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let len = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().ok()?) as usize;
        let start = offset + 8;
        if id == b"fmt " {
            if len < 16 || start.checked_add(len)? > bytes.len() {
                return None;
            }
            let fmt = u16::from_le_bytes([bytes[start], bytes[start + 1]]);
            let channels = u16::from_le_bytes([bytes[start + 2], bytes[start + 3]]);
            let sample_rate = u32::from_le_bytes(bytes[start + 4..start + 8].try_into().ok()?);
            let bits = u16::from_le_bytes([bytes[start + 14], bytes[start + 15]]);
            if fmt != 1 || channels != 1 || bits != 16 || !valid_sample_rate(sample_rate) {
                return None;
            }
            rate = Some(sample_rate);
        } else if id == b"data" {
            let rate = rate?;
            let end = start.checked_add(len)?;
            if end > bytes.len() || len % 2 != 0 {
                return None;
            }
            return Some((rate, &bytes[start..end]));
        }
        let next = start.checked_add(len)?.checked_add(len & 1)?;
        if next <= offset {
            return None;
        }
        offset = next;
    }
    None
}

/// Decodes a WAV into 16 kHz mono f32, the input every transcribe.cpp model takes.
fn pcm_16k(bytes: &[u8]) -> Result<Vec<f32>, String> {
    if let Some((rate, pcm_le)) = pcm16_mono_slice(bytes) {
        return Ok(resample_le_i16_mono_to_16k(pcm_le, rate));
    }
    let mut wav = hound::WavReader::new(std::io::Cursor::new(bytes)).map_err(|e| format!("Audio no válido: {e}"))?;
    let spec = wav.spec();
    if !valid_sample_rate(spec.sample_rate) {
        return Err(format!(
            "Audio no válido: velocidad de muestreo no admitida ({})",
            spec.sample_rate
        ));
    }
    let channels = usize::from(spec.channels.max(1));
    if channels == 1 {
        let mono: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Float => wav.samples::<f32>().filter_map(Result::ok).collect(),
            hound::SampleFormat::Int => {
                let inv = 1.0f32 / (1i64 << (spec.bits_per_sample.max(1) - 1)) as f32;
                wav.samples::<i32>().filter_map(Result::ok).map(|s| s as f32 * inv).collect()
            }
        };
        return Ok(resample(&mono, spec.sample_rate));
    }
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => wav.samples::<f32>().filter_map(Result::ok).collect(),
        hound::SampleFormat::Int => {
            let inv = 1.0f32 / (1i64 << (spec.bits_per_sample.max(1) - 1)) as f32;
            wav.samples::<i32>().filter_map(Result::ok).map(|s| s as f32 * inv).collect()
        }
    };
    let inv_ch = 1.0f32 / channels as f32;
    let mono: Vec<f32> = interleaved
        .chunks(channels)
        .map(|f| f.iter().sum::<f32>() * if f.len() == channels { inv_ch } else { 1.0 / f.len() as f32 })
        .collect();
    Ok(resample(&mono, spec.sample_rate))
}

/// Decodes any WAV (16-bit or higher depth, mono or stereo) into 16 kHz mono
/// 16-bit little-endian PCM, the only input the subscription voice services take.
pub(crate) fn wav_to_pcm16_16k(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if let Some((16_000, pcm)) = pcm16_mono_slice(bytes) {
        return Ok(pcm.to_vec());
    }
    let samples = pcm_16k(bytes)?;
    let mut out = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        let q = (sample * 32768.0).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        out.extend_from_slice(&q.to_le_bytes());
    }
    Ok(out)
}

#[inline]
fn sinc_blackman(t: f64, cutoff: f64, width: f64) -> f64 {
    let x = std::f64::consts::PI * cutoff * t;
    let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
    let u = std::f64::consts::PI * t / width;
    sinc * (0.42 + 0.5 * u.cos() + 0.08 * (2.0 * u).cos())
}

#[inline(always)]
fn dot_f32(window: &[f32], taps: &[f32]) -> f32 {
    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;
    let mut ws = window.chunks_exact(4);
    let mut ts = taps.chunks_exact(4);
    for (w, t) in ws.by_ref().zip(ts.by_ref()) {
        s0 += w[0] * t[0];
        s1 += w[1] * t[1];
        s2 += w[2] * t[2];
        s3 += w[3] * t[3];
    }
    let mut sum = (s0 + s1) + (s2 + s3);
    for (&w, &t) in ws.remainder().iter().zip(ts.remainder()) {
        sum += w * t;
    }
    sum
}

#[inline(always)]
fn dot_le_i16(bytes: &[u8], taps_scaled: &[f32]) -> f32 {
    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;
    let mut bs = bytes.chunks_exact(8);
    let mut ts = taps_scaled.chunks_exact(4);
    for (b, t) in bs.by_ref().zip(ts.by_ref()) {
        s0 += i16::from_le_bytes([b[0], b[1]]) as f32 * t[0];
        s1 += i16::from_le_bytes([b[2], b[3]]) as f32 * t[1];
        s2 += i16::from_le_bytes([b[4], b[5]]) as f32 * t[2];
        s3 += i16::from_le_bytes([b[6], b[7]]) as f32 * t[3];
    }
    let mut sum = (s0 + s1) + (s2 + s3);
    for (b, &t) in bs.remainder().chunks_exact(2).zip(ts.remainder()) {
        sum += i16::from_le_bytes([b[0], b[1]]) as f32 * t;
    }
    sum
}

#[inline]
fn edge_sample_f32(input: &[f32], center: f64, first: i64, last: i64, cutoff: f64, width: f64) -> f32 {
    let lo = first.max(0) as usize;
    let hi = last.min(input.len() as i64 - 1) as usize;
    let (mut sum, mut weights) = (0.0f64, 0.0f64);
    for (offset, &sample) in input[lo..=hi].iter().enumerate() {
        let w = sinc_blackman((lo + offset) as f64 - center, cutoff, width);
        sum += f64::from(sample) * w;
        weights += w;
    }
    if weights == 0.0 { 0.0 } else { (sum / weights) as f32 }
}

#[inline]
fn edge_sample_le_i16(pcm_le: &[u8], n: usize, center: f64, first: i64, last: i64, cutoff: f64, width: f64) -> f32 {
    let lo = first.max(0) as usize;
    let hi = last.min(n as i64 - 1) as usize;
    let (mut sum, mut weights) = (0.0f64, 0.0f64);
    for k in lo..=hi {
        let s = i16::from_le_bytes([pcm_le[k * 2], pcm_le[k * 2 + 1]]);
        let w = sinc_blackman(k as f64 - center, cutoff, width);
        sum += (f64::from(s) / 32768.0) * w;
        weights += w;
    }
    if weights == 0.0 { 0.0 } else { (sum / weights) as f32 }
}

const FIR_48K_HALF: usize = 50;
const FIR_48K_TAPS: usize = FIR_48K_HALF * 2 + 1;

struct Fir48k {
    taps: [f32; FIR_48K_TAPS],
    taps_i16: [f32; FIR_48K_TAPS],
    cutoff: f64,
    width: f64,
}

fn fir_48k() -> &'static Fir48k {
    static FIR: OnceLock<Fir48k> = OnceLock::new();
    FIR.get_or_init(|| {
        let cutoff = (16_000.0 / 48_000.0) * 0.95;
        let width = 16.0 / cutoff;
        let mut raw = [0.0f64; FIR_48K_TAPS];
        let mut total = 0.0f64;
        for (idx, slot) in raw.iter_mut().enumerate() {
            let offset = idx as i64 - FIR_48K_HALF as i64;
            let w = sinc_blackman(offset as f64, cutoff, width);
            *slot = w;
            total += w;
        }
        let mut taps = [0.0f32; FIR_48K_TAPS];
        let mut taps_i16 = [0.0f32; FIR_48K_TAPS];
        for idx in 0..FIR_48K_TAPS {
            let norm = raw[idx] / total;
            taps[idx] = norm as f32;
            taps_i16[idx] = (norm / 32768.0) as f32;
        }
        Fir48k { taps, taps_i16, cutoff, width }
    })
}

struct PolyphaseTable {
    up: usize,
    step_q: i64,
    step_r: usize,
    stride: usize,
    meta: Vec<(i64, usize)>,
    taps: Vec<f32>,
    taps_i16: Vec<f32>,
    cutoff: f64,
    width: f64,
}

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

impl PolyphaseTable {
    fn build(rate: u32) -> Self {
        let g = gcd_u64(u64::from(rate), 16_000);
        let up = (16_000 / g) as usize;
        let down = u64::from(rate) / g;
        let ratio = 16_000.0 / f64::from(rate);
        let cutoff = ratio.min(1.0) * 0.95;
        let width = 16.0 / cutoff;
        let mut meta = Vec::with_capacity(up);
        let mut stride = 0usize;
        for phase in 0..up {
            let fraction = phase as f64 / up as f64;
            let low = (fraction - width).ceil() as i64;
            let high = (fraction + width).floor() as i64;
            let len = (high - low + 1).max(0) as usize;
            stride = stride.max(len);
            meta.push((low, len));
        }
        let mut taps = vec![0.0f32; up * stride];
        let mut taps_i16 = vec![0.0f32; up * stride];
        let mut raw = Vec::with_capacity(stride);
        for (phase, &(low, len)) in meta.iter().enumerate() {
            let fraction = phase as f64 / up as f64;
            raw.clear();
            let mut total = 0.0f64;
            for j in 0..len {
                let w = sinc_blackman((low + j as i64) as f64 - fraction, cutoff, width);
                raw.push(w);
                total += w;
            }
            let row = phase * stride;
            for (j, &w) in raw.iter().enumerate() {
                let norm = w / total;
                taps[row + j] = norm as f32;
                taps_i16[row + j] = (norm / 32768.0) as f32;
            }
        }
        Self {
            up,
            step_q: (down / up as u64) as i64,
            step_r: (down % up as u64) as usize,
            stride,
            meta,
            taps,
            taps_i16,
            cutoff,
            width,
        }
    }
}

fn cached_polyphase(rate: u32) -> Option<Arc<PolyphaseTable>> {
    if !valid_sample_rate(rate) {
        return None;
    }
    // Lock-free OnceLock tables for standard capture rates.
    macro_rules! fast_table {
        ($rate:expr) => {{
            static TABLE: OnceLock<Arc<PolyphaseTable>> = OnceLock::new();
            Some(Arc::clone(TABLE.get_or_init(|| Arc::new(PolyphaseTable::build($rate)))))
        }};
    }
    match rate {
        44_100 => return fast_table!(44_100),
        96_000 => return fast_table!(96_000),
        32_000 => return fast_table!(32_000),
        24_000 => return fast_table!(24_000),
        22_050 => return fast_table!(22_050),
        8_000 => return fast_table!(8_000),
        _ => {}
    }
    let up = 16_000 / gcd_u64(u64::from(rate), 16_000);
    if up > 1024 {
        return None;
    }
    static EXTRA: OnceLock<Mutex<HashMap<u32, Arc<PolyphaseTable>>>> = OnceLock::new();
    let cache = EXTRA.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(table) = guard.get(&rate) {
        return Some(Arc::clone(table));
    }
    let table = Arc::new(PolyphaseTable::build(rate));
    if guard.len() < 16 {
        guard.insert(rate, Arc::clone(&table));
    }
    Some(table)
}

/// Direct 16-bit mono little-endian PCM to 16 kHz mono f32 resampler without
/// intermediate `Vec<f32>` allocations. Uses a direct 3:1 low-pass FIR for 48 kHz
/// and cached flat f32 polyphase tap tables for other standard rates.
pub(crate) fn resample_le_i16_mono_to_16k(pcm_le: &[u8], rate: u32) -> Vec<f32> {
    if !valid_sample_rate(rate) {
        return Vec::new();
    }
    let n = pcm_le.len() / 2;
    if n == 0 {
        return Vec::new();
    }
    if rate == 16_000 {
        const INV: f32 = 1.0 / 32768.0;
        let mut out = Vec::with_capacity(n);
        for pair in pcm_le.chunks_exact(2) {
            out.push(i16::from_le_bytes([pair[0], pair[1]]) as f32 * INV);
        }
        return out;
    }
    if rate == 48_000 {
        let fir = fir_48k();
        let count = ((n as f64 * (16_000.0 / 48_000.0)).floor() as usize).min(n.saturating_mul(2));
        let mut out = Vec::with_capacity(count);
        let first_interior = if n > FIR_48K_HALF {
            ((FIR_48K_HALF + 2) / 3).min(count)
        } else {
            count
        };
        let end_interior = if n > FIR_48K_HALF {
            ((n - FIR_48K_HALF - 1) / 3 + 1).min(count).max(first_interior)
        } else {
            count
        };
        for i in 0..first_interior {
            let base = (i * 3) as i64;
            out.push(edge_sample_le_i16(
                pcm_le,
                n,
                base as f64,
                base - FIR_48K_HALF as i64,
                base + FIR_48K_HALF as i64,
                fir.cutoff,
                fir.width,
            ));
        }
        for i in first_interior..end_interior {
            let base = i * 3;
            let start = (base - FIR_48K_HALF) * 2;
            let end = (base + FIR_48K_HALF + 1) * 2;
            out.push(dot_le_i16(&pcm_le[start..end], &fir.taps_i16));
        }
        for i in end_interior..count {
            let base = (i * 3) as i64;
            out.push(edge_sample_le_i16(
                pcm_le,
                n,
                base as f64,
                base - FIR_48K_HALF as i64,
                base + FIR_48K_HALF as i64,
                fir.cutoff,
                fir.width,
            ));
        }
        return out;
    }
    if let Some(table) = cached_polyphase(rate) {
        let count =
            ((n as f64 * (16_000.0 / f64::from(rate))).floor() as usize).min(n.saturating_mul(2));
        let mut out = Vec::with_capacity(count);
        let mut base = 0i64;
        let mut phase = 0usize;
        let last_valid = n as i64 - 1;
        for _ in 0..count {
            let (low, len) = table.meta[phase];
            let first = base + low;
            let last = first + len as i64 - 1;
            if first >= 0 && last <= last_valid {
                let row = phase * table.stride;
                let taps = &table.taps_i16[row..row + len];
                let slice = &pcm_le[(first as usize) * 2..(last as usize + 1) * 2];
                out.push(dot_le_i16(slice, taps));
            } else {
                let center = base as f64 + phase as f64 / table.up as f64;
                out.push(edge_sample_le_i16(pcm_le, n, center, first, last, table.cutoff, table.width));
            }
            base += table.step_q;
            phase += table.step_r;
            if phase >= table.up {
                phase -= table.up;
                base += 1;
            }
        }
        return out;
    }
    const INV: f32 = 1.0 / 32768.0;
    let mono: Vec<f32> = pcm_le
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 * INV)
        .collect();
    resample(&mono, rate)
}

// Band-limited Blackman-sinc resampling in f32:
// - 48 kHz -> 16 kHz uses a direct 3:1 FIR decimation kernel (no phase table or HashMap).
// - Other standard rates reuse a cached flat f32 polyphase table (OnceLock) with
//   incremental phase stepping (zero divisions and zero HashMap lookups per sample).
fn resample(input: &[f32], rate: u32) -> Vec<f32> {
    if !valid_sample_rate(rate) {
        return Vec::new();
    }
    if rate == 16_000 || input.is_empty() {
        return input.to_vec();
    }
    let n = input.len();
    let max_count = n.saturating_mul(2);
    if rate == 48_000 {
        let fir = fir_48k();
        let count = ((n as f64 * (16_000.0 / 48_000.0)).floor() as usize).min(max_count);
        let mut out = Vec::with_capacity(count);
        let first_interior = if n > FIR_48K_HALF {
            ((FIR_48K_HALF + 2) / 3).min(count)
        } else {
            count
        };
        let end_interior = if n > FIR_48K_HALF {
            ((n - FIR_48K_HALF - 1) / 3 + 1).min(count).max(first_interior)
        } else {
            count
        };
        for i in 0..first_interior {
            let base = (i * 3) as i64;
            out.push(edge_sample_f32(
                input,
                base as f64,
                base - FIR_48K_HALF as i64,
                base + FIR_48K_HALF as i64,
                fir.cutoff,
                fir.width,
            ));
        }
        for i in first_interior..end_interior {
            let base = i * 3;
            out.push(dot_f32(&input[base - FIR_48K_HALF..base + FIR_48K_HALF + 1], &fir.taps));
        }
        for i in end_interior..count {
            let base = (i * 3) as i64;
            out.push(edge_sample_f32(
                input,
                base as f64,
                base - FIR_48K_HALF as i64,
                base + FIR_48K_HALF as i64,
                fir.cutoff,
                fir.width,
            ));
        }
        return out;
    }
    if let Some(table) = cached_polyphase(rate) {
        let count =
            ((n as f64 * (16_000.0 / f64::from(rate))).floor() as usize).min(max_count);
        let mut out = Vec::with_capacity(count);
        let mut base = 0i64;
        let mut phase = 0usize;
        let last_valid = n as i64 - 1;
        for _ in 0..count {
            let (low, len) = table.meta[phase];
            let first = base + low;
            let last = first + len as i64 - 1;
            if first >= 0 && last <= last_valid {
                let row = phase * table.stride;
                let taps = &table.taps[row..row + len];
                out.push(dot_f32(&input[first as usize..=last as usize], taps));
            } else {
                let center = base as f64 + phase as f64 / table.up as f64;
                out.push(edge_sample_f32(input, center, first, last, table.cutoff, table.width));
            }
            base += table.step_q;
            phase += table.step_r;
            if phase >= table.up {
                phase -= table.up;
                base += 1;
            }
        }
        return out;
    }
    let ratio = 16_000.0 / f64::from(rate);
    let cutoff = ratio.min(1.0) * 0.95;
    let width = 16.0 / cutoff;
    let count = ((n as f64 * ratio).floor() as usize).min(max_count);
    (0..count)
        .map(|i| {
            let center = i as f64 / ratio;
            let first = (center - width).ceil() as i64;
            let last = (center + width).floor() as i64;
            edge_sample_f32(input, center, first, last, cutoff, width)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampling_keeps_duration_and_level() {
        let tone: Vec<f32> = (0..48_000).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5).collect();
        let out = resample(&tone, 48_000);
        assert_eq!(out.len(), 16_000);
        let peak = out.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!((0.45..=0.52).contains(&peak), "{peak}");
        assert_eq!(resample(&tone[..10], 16_000).len(), 10);
        assert_eq!(resample(&tone[..100], 8_000).len(), 200);
    }

    /// The original per-sample windowed sinc, kept to pin the cached-phase version to it.
    fn resample_reference(input: &[f32], rate: u32) -> Vec<f32> {
        let ratio = 16_000.0 / rate as f64;
        let cutoff = ratio.min(1.0) * 0.95;
        let width = 16.0 / cutoff;
        let count = (input.len() as f64 * ratio).floor() as usize;
        (0..count)
            .map(|i| {
                let center = i as f64 / ratio;
                let first = (center - width).ceil().max(0.0) as usize;
                let last = ((center + width).floor() as usize).min(input.len() - 1);
                let (mut sum, mut weights) = (0.0f64, 0.0f64);
                for (k, sample) in input.iter().enumerate().take(last + 1).skip(first) {
                    let t = k as f64 - center;
                    let x = std::f64::consts::PI * cutoff * t;
                    let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
                    let u = std::f64::consts::PI * t / width;
                    let window = 0.42 + 0.5 * u.cos() + 0.08 * (2.0 * u).cos();
                    sum += f64::from(*sample) * sinc * window;
                    weights += sinc * window;
                }
                (sum / weights) as f32
            })
            .collect()
    }

    #[test]
    fn cached_phase_resampling_matches_the_per_sample_kernel() {
        for rate in [48_000u32, 44_100, 32_000, 22_050, 8_000] {
            let signal: Vec<f32> = (0..rate as usize / 2)
                .map(|i| (i as f32 * 0.05).sin() * 0.3 + (i as f32 * 0.31).sin() * 0.1 + ((i * 7919) % 101) as f32 / 1_000.0)
                .collect();
            let (fast, reference) = (resample(&signal, rate), resample_reference(&signal, rate));
            assert_eq!(fast.len(), reference.len(), "{rate}");
            let worst = fast.iter().zip(&reference).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
            assert!(worst < 1e-5, "{rate} Hz differs by {worst}");
        }
    }

    #[test]
    fn resampling_rejects_frequencies_above_the_new_nyquist() {
        // 11 kHz cannot exist at 16 kHz; a box average folds it back to 5 kHz.
        let hiss: Vec<f32> = (0..48_000).map(|i| (i as f32 * 11_000.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5).collect();
        let out = resample(&hiss, 48_000);
        let rms = (out[1_000..15_000].iter().map(|s| s * s).sum::<f32>() / 14_000.0).sqrt();
        assert!(rms < 0.01, "{rms}");
    }

    #[test]
    fn invalid_wav_sample_rates_are_rejected_without_huge_allocations() {
        let pcm: Vec<u8> = (0..160i32)
            .flat_map(|i| (((i * 393 - 30_000) as i16)).to_le_bytes())
            .collect();
        for bad_rate in [1u32, 1_600_000_048] {
            let mut wav = crate::audio::encode_pcm16_mono_wav(16_000, &pcm);
            wav[24..28].copy_from_slice(&bad_rate.to_le_bytes());
            assert!(pcm16_mono_slice(&wav).is_none(), "{bad_rate}");
            let wav_err = wav_to_pcm16_16k(&wav).unwrap_err();
            assert!(wav_err.starts_with("Audio no válido"), "{bad_rate}: {wav_err}");
            let pcm_err = pcm_16k(&wav).unwrap_err();
            assert!(pcm_err.starts_with("Audio no válido"), "{bad_rate}: {pcm_err}");
            assert!(resample(&[0.1f32; 16], bad_rate).is_empty(), "{bad_rate}");
            assert!(resample_le_i16_mono_to_16k(&pcm, bad_rate).is_empty(), "{bad_rate}");
        }
        assert!(!valid_sample_rate(0));
        assert!(!valid_sample_rate(7_999));
        assert!(!valid_sample_rate(192_001));
        assert!(valid_sample_rate(8_000));
        assert!(valid_sample_rate(192_000));
    }

    #[test]
    fn wav_48k_still_resamples_to_16k() {
        let at_48k: Vec<u8> = (0..4_800i32)
            .flat_map(|i| {
                let sample = ((i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5 * 32_768.0) as i16;
                sample.to_le_bytes()
            })
            .collect();
        let wav = crate::audio::encode_pcm16_mono_wav(48_000, &at_48k);
        let out = wav_to_pcm16_16k(&wav).expect("48k wav");
        assert_eq!(out.len(), 1_600 * 2);
        let peak = out
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(peak > 10_000, "{peak}");
        assert_eq!(pcm_16k(&wav).expect("48k pcm").len(), 1_600);
    }

    #[test]
    fn wav_16k_fast_path_returns_identical_pcm_bytes() {
        let mut pcm: Vec<u8> = (0..320i32)
            .flat_map(|i| (((i * 997) % 65_536 - 32_768) as i16).to_le_bytes())
            .collect();
        pcm[..2].copy_from_slice(&i16::MIN.to_le_bytes());
        pcm[2..4].copy_from_slice(&i16::MAX.to_le_bytes());
        let wav = crate::audio::encode_pcm16_mono_wav(16_000, &pcm);
        assert_eq!(pcm16_mono_slice(&wav), Some((16_000, pcm.as_slice())));
        assert_eq!(wav_to_pcm16_16k(&wav).expect("16k fast path"), pcm);
    }

    #[test]
    fn catalog_ids_are_unique_and_pinned() {
        assert!(MODELS.len() >= 9);
        for model in MODELS {
            assert_eq!(MODELS.iter().filter(|m| m.id == model.id).count(), 1);
            assert_eq!(model.sha256.len(), 64);
            assert_eq!(model.revision.len(), 40);
            assert!(model.bytes > 0);
            assert!(!model.architecture.is_empty());
            assert!(!model.languages.is_empty());
        }
    }

    #[test]
    fn dictionary_vocabulary_deduplicates_and_keeps_active_rules() {
        let rules = vec![
            Rule { id: "1".into(), source: "wispara".into(), target: "Whispera".into(), enabled: true },
            Rule { id: "2".into(), source: "wispera".into(), target: "whispera".into(), enabled: true },
            Rule { id: "3".into(), source: "off".into(), target: "Ignorado".into(), enabled: false },
            Rule { id: "4".into(), source: "grok".into(), target: "Groq".into(), enabled: true },
        ];
        let vocab = dictionary_vocabulary(&rules);
        assert_eq!(vocab, vec!["Whispera".to_owned(), "Groq".to_owned()]);
    }

    #[test]
    fn build_run_options_uses_vocabulary_or_prompt_and_whisper_extension() {
        let rules = vec![Rule {
            id: "1".into(),
            source: "sika".into(),
            target: "Syka".into(),
            enabled: true,
        }];
        let whisper_vocab = build_run_options("whisper", Some("es".into()), true, true, &rules);
        assert_eq!(whisper_vocab.language.as_deref(), Some("es"));
        assert_eq!(whisper_vocab.vocabulary, vec!["Syka".to_owned()]);
        assert!(whisper_vocab.prompt.is_none());
        assert!(matches!(whisper_vocab.family, Some(RunExtension::Whisper(_))));

        let ctx_only = build_run_options("qwen3_asr", Some("es".into()), false, true, &rules);
        assert!(ctx_only.vocabulary.is_empty());
        assert!(ctx_only.prompt.as_deref().is_some_and(|p| p.contains("Syka")));
        assert!(ctx_only.family.is_none());
    }

    #[test]
    fn live_stream_reads_whole_resampler_periods_until_stopped() {
        assert_eq!(resample_period(16_000), 1);
        assert_eq!(resample_period(48_000), 3);
        assert_eq!(resample_period(44_100), 441);
        assert_eq!(resample_period(0), 1);
        // 48 kHz: 1001 samples available -> 999 consumed (333 whole periods), 2 kept for later.
        assert_eq!(stream_read_len(2_002, 48_000, false), 1_998);
        assert_eq!(stream_read_len(2_003, 48_000, false), 1_998);
        // Once stopped, the tail is consumed entirely (even-aligned).
        assert_eq!(stream_read_len(2_003, 48_000, true), 2_002);
        // 44.1 kHz: one period is 441 samples (882 bytes).
        assert_eq!(stream_read_len(800, 44_100, false), 0);
        assert_eq!(stream_read_len(1_000, 44_100, false), 882);
        // Chunked resampling of whole periods matches one-shot resampling in length.
        let pcm: Vec<u8> = (0..48_000u32).flat_map(|i| ((i % 200) as i16 * 50).to_le_bytes()).collect();
        let whole = resample_le_i16_mono_to_16k(&pcm, 48_000).len();
        let mut chunked = 0;
        let mut offset = 0usize;
        for step in [10_002usize, 7_000, 31_337, 50_000] {
            let take = stream_read_len((pcm.len() - offset).min(step) as u64, 48_000, false);
            chunked += resample_le_i16_mono_to_16k(&pcm[offset..offset + take], 48_000).len();
            offset += take;
        }
        let tail = stream_read_len((pcm.len() - offset) as u64, 48_000, true);
        chunked += resample_le_i16_mono_to_16k(&pcm[offset..offset + tail], 48_000).len();
        assert_eq!(chunked, whole);
    }

    #[test]
    fn language_hint_never_sends_a_language_the_model_does_not_advertise() {
        let en_only = vec!["en".to_owned()];
        // Parakeet Unified EN with the default Spanish setting: no hint, not a failed run.
        assert_eq!(language_for("es", true, false, &en_only), None);
        assert_eq!(language_for("en", true, false, &en_only).as_deref(), Some("en"));
        assert_eq!(language_for("auto", true, false, &en_only), None);
        // Models that take no hint (Parakeet v3, Granite) never get one.
        assert_eq!(language_for("es", false, false, &["es".to_owned()]), None);
        // Nemotron advertises bare codes: send the bare code, not a guessed region form.
        let nemotron: Vec<String> = NEMOTRON_LANGS.iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(language_for("es", true, true, &nemotron).as_deref(), Some("es"));
        // A model advertising only region forms still gets the mapped locale.
        assert_eq!(language_for("es", true, true, &["es-ES".to_owned()]).as_deref(), Some("es-ES"));
        assert_eq!(language_for("es", true, false, &["es-ES".to_owned()]), None);
        // Unknown language lists (older GGUFs) and "*" leave the gate inert.
        assert_eq!(language_for("pt", true, false, &[]).as_deref(), Some("pt"));
        assert_eq!(language_for("pt", true, false, &["*".to_owned()]).as_deref(), Some("pt"));
    }

    #[test]
    fn catalog_language_lists_cover_hints_used_by_settings() {
        for model in MODELS.iter().filter(|m| m.language_hint) {
            let langs: Vec<String> = model.languages.iter().map(|s| (*s).to_owned()).collect();
            for code in ["es", "en", "pt", "auto"] {
                if let Some(hint) = language_for(code, true, model.locale_hint, &langs) {
                    assert!(
                        langs.iter().any(|l| l == &hint || l == "*"),
                        "{} would send unsupported hint {hint}",
                        model.id
                    );
                }
            }
        }
    }

    #[test]
    fn smart_pause_chunking_cuts_at_the_pause_and_fixed_windows_do_not() {
        // 60 s of a voice-like tone with one clear 1.2 s pause around 20 s, 30 s window.
        let rate = 16_000usize;
        let mut pcm: Vec<f32> = (0..60 * rate)
            .map(|i| (i as f32 * 0.08).sin() * 0.35)
            .collect();
        for sample in &mut pcm[20 * rate..(21 * rate + rate / 5)] {
            *sample = 0.0;
        }
        let chunk = 30 * rate;
        let smart = chunk_plan(&pcm, chunk, true, true);
        let fixed = chunk_plan(&pcm, chunk, true, false);
        let expected_smart: Vec<_> = crate::pause_segmenter::split_at_pauses(&pcm, chunk)
            .into_iter()
            .map(|(start, end)| start..end)
            .collect();
        assert_eq!(smart, expected_smart);
        assert_eq!(fixed, chunk_ranges(pcm.len(), chunk));
        assert_eq!(fixed, vec![0..chunk, chunk..pcm.len()]);
        assert_ne!(smart, fixed, "the pause-aware plan must cut inside the silence");
        let first_cut = smart[0].end;
        assert!((20 * rate..=21 * rate + rate / 5).contains(&first_cut), "cut at {first_cut}");
        for plan in [&smart, &fixed] {
            assert_eq!(plan.first().unwrap().start, 0);
            assert_eq!(plan.last().unwrap().end, pcm.len());
            assert!(plan.windows(2).all(|w| w[0].end == w[1].start));
            assert!(plan.iter().all(|r| r.len() <= chunk));
        }
        // Unwindowed models and short takes decode in one piece either way.
        assert_eq!(chunk_plan(&pcm, pcm.len(), false, true), vec![0..pcm.len()]);
        assert_eq!(chunk_plan(&pcm[..rate], chunk, true, true), vec![0..rate]);
    }

    #[test]
    fn light_mode_unloads_sooner_and_right_after_use() {
        assert_eq!(idle_unload_after(false), Duration::from_secs(120));
        assert_eq!(idle_unload_after(true), Duration::from_secs(45));
        assert_eq!(detector_idle_unload_after(false), Duration::from_secs(90));
        assert_eq!(detector_idle_unload_after(true), Duration::from_secs(45));
        assert!(unload_after_use(true, Some(12_000)));
        assert!(unload_after_use(false, Some(1_535)), "critical free RAM");
        assert!(!unload_after_use(false, Some(1_536)));
        assert!(!unload_after_use(false, None));
    }

    #[test]
    fn speculative_preload_respects_light_mode_and_free_ram() {
        let gb = 1_073_741_824u64;
        // A dictation the user started always loads.
        assert_eq!(preload_decision(false, true, true, Some(8 * gb), Some(512)), PreloadDecision::Load);
        assert_eq!(preload_decision(true, false, false, Some(gb), Some(8_000)), PreloadDecision::Load);
        assert_eq!(preload_decision(true, true, false, Some(gb), Some(8_000)), PreloadDecision::SkipLightMode);
        assert_eq!(preload_decision(true, false, true, Some(gb), Some(8_000)), PreloadDecision::SkipLowMemory);
        // 1.6 GB model with 2.4 GB free: 67% > 65%.
        assert_eq!(
            preload_decision(true, false, false, Some(1_600 * 1_048_576), Some(2_400)),
            PreloadDecision::SkipTooLarge { model_mb: 1_600, available_mb: 2_400 }
        );
        assert_eq!(preload_decision(true, false, false, Some(1_500 * 1_048_576), Some(2_400)), PreloadDecision::Load);
        // Unknown size or free RAM does not block.
        assert_eq!(preload_decision(true, false, false, None, Some(100)), PreloadDecision::Load);
        assert!(PreloadDecision::SkipTooLarge { model_mb: 1_600, available_mb: 2_400 }.message().unwrap().contains("65%"));
        assert!(PreloadDecision::Load.message().is_none());
    }

    #[test]
    fn chunk_ranges_split_evenly_without_tiny_tails() {
        assert!(chunk_ranges(0, 480_000).is_empty());
        assert_eq!(chunk_ranges(100, 0), vec![0..100]);
        assert_eq!(chunk_ranges(480_000, 480_000), vec![0..480_000]);
        // 30.05 s at a 30 s window: two ~15 s halves, not 30 s + 50 ms.
        let ranges = chunk_ranges(480_800, 480_000);
        assert_eq!(ranges.len(), 2);
        assert!(ranges.iter().all(|r| r.len() >= 240_000 && r.len() <= 480_000));
        for (len, max) in [(1_000_001usize, 560_000usize), (16_001, 16_000), (5, 2)] {
            let ranges = chunk_ranges(len, max);
            assert_eq!(ranges.first().unwrap().start, 0);
            assert_eq!(ranges.last().unwrap().end, len);
            assert!(ranges.windows(2).all(|w| w[0].end == w[1].start));
            assert!(ranges.iter().all(|r| !r.is_empty() && r.len() <= max));
        }
    }

    #[test]
    fn prompting_text_drops_terms_the_runtime_would_reject() {
        assert!(safe_prompting_text("Whispera"));
        assert!(safe_prompting_text("C++ <3 y [nota sin cierre"));
        assert!(safe_prompting_text("a < b, y luego un texto bastante largo que supera los 48 bytes > c"));
        assert!(!safe_prompting_text("<|endoftext|>"));
        assert!(!safe_prompting_text("[BLANK]"));
        assert!(!safe_prompting_text("nul\0byte"));
        let rules = vec![
            Rule { id: "1".into(), source: "fin".into(), target: "<|endoftext|>".into(), enabled: true },
            Rule { id: "2".into(), source: "sika".into(), target: "Syka".into(), enabled: true },
        ];
        assert_eq!(dictionary_vocabulary(&rules), vec!["Syka".to_owned()]);
        let prompt = build_run_options("qwen3_asr", None, false, true, &rules).prompt.unwrap();
        assert!(prompt.contains("Syka") && !prompt.contains("<|"));
        let only_bad = &rules[..1];
        assert!(build_run_options("qwen3_asr", None, false, true, only_bad).prompt.is_none());
    }

    #[test]
    fn nemotron_locale_maps_spanish_english_and_portuguese() {
        assert_eq!(nemotron_locale("es"), "es-ES");
        assert_eq!(nemotron_locale("en"), "en-US");
        assert_eq!(nemotron_locale("pt"), "pt-BR");
    }
}
