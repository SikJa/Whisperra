use crate::storage::{Rule, Settings};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{Arc, Mutex, OnceLock},
};

fn client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    // Never follow a redirect to another origin: custom auth headers would follow it.
    CLIENT.get_or_init(|| crate::stt_providers::http_client_builder()
        .timeout(std::time::Duration::from_secs(180))
        // An unreachable network fails in seconds instead of holding "processing"
        // for the whole request timeout.
        .connect_timeout(std::time::Duration::from_secs(8))
        .pool_idle_timeout(std::time::Duration::from_secs(120))
        .build().map_err(|_| "No se pudo iniciar la conexion".to_owned()))
        .as_ref().map_err(Clone::clone)
}

/// Opens the connection to the active remote STT host ahead of the upload:
/// resolving the name and the TLS handshake otherwise happen after the user
/// stopped speaking. Nothing is sent but an unauthenticated HEAD for the host root.
pub fn warm_for(settings: &Settings) {
    let profile = crate::stt_providers::active_profile(settings);
    let target = match crate::cli_stt::warm_origin(&profile.kind) {
        Some(origin) => origin.to_owned(),
        None => {
            let Ok(mut parsed) = reqwest::Url::parse(&profile.base_url) else { return; };
            parsed.set_path("/");
            parsed.set_query(None);
            parsed.to_string()
        }
    };
    warm_url(&target);
}

fn warm_url(target: &str) {
    static LAST: std::sync::Mutex<Option<(String, std::time::Instant)>> = std::sync::Mutex::new(None);
    {
        let Ok(mut last) = LAST.lock() else { return; };
        // A pooled connection stays usable for a while; do not reopen it per keypress.
        if last
            .as_ref()
            .is_some_and(|(u, at)| u == target && at.elapsed() < std::time::Duration::from_secs(45))
        {
            return;
        }
        *last = Some((target.to_owned(), std::time::Instant::now()));
    }
    let Ok(client) = client() else { return; };
    let url = target.to_owned();
    tauri::async_runtime::spawn(async move {
        let _ = client.head(&url).timeout(std::time::Duration::from_secs(5)).send().await;
    });
}

pub fn entry() -> Result<keyring::Entry, String> {
    crate::stt_providers::keyring_entry(crate::stt_providers::DEFAULT_GROQ_ID)
}
pub fn save_key(key: &str) -> Result<(), String> {
    crate::stt_providers::save_key(crate::stt_providers::DEFAULT_GROQ_ID, key)
}
pub fn corrections(text: &str, rules: &[Rule]) -> String {
    corrections_many(&[text], rules).pop().unwrap_or_default()
}
struct CompiledRule {
    first_token: String,
    target: String,
    pattern: String,
    regex: OnceLock<Option<regex::Regex>>,
}

fn rules_signature(rules: &[Rule]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for r in rules {
        if !r.enabled {
            continue;
        }
        let source = r.source.trim();
        if source.is_empty() {
            continue;
        }
        let target = r.target.trim();
        hasher.update((source.len() as u64).to_le_bytes());
        hasher.update(source.as_bytes());
        hasher.update((target.len() as u64).to_le_bytes());
        hasher.update(target.as_bytes());
    }
    hasher.finalize().into()
}

fn compiled_rules(rules: &[Rule]) -> Arc<Vec<CompiledRule>> {
    static CACHE: OnceLock<Mutex<Vec<([u8; 32], Arc<Vec<CompiledRule>>)>>> = OnceLock::new();
    let sig = rules_signature(rules);
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut guard) = cache.lock() {
        if let Some(pos) = guard.iter().position(|(key, _)| *key == sig) {
            let entry = guard.remove(pos);
            let hit = Arc::clone(&entry.1);
            guard.push(entry);
            return hit;
        }
    }
    // Stored rules keep what the user typed; a stray space must not stop a
    // match at the end of a sentence or swallow the space beside the word.
    let mut active: Vec<(&str, &str)> = rules
        .iter()
        .filter(|r| r.enabled && !r.source.trim().is_empty())
        .map(|r| (r.source.trim(), r.target.trim()))
        .collect();
    active.sort_by_key(|(source, _)| std::cmp::Reverse(source.chars().count()));
    let mut compiled = Vec::with_capacity(active.len());
    for (source, target) in active {
        // Whisper is inconsistent with accents and joins phrases with spaces,
        // hyphens or commas: match on folded text and accept any of those.
        let folded_source = fold(source);
        let raw_tokens: Vec<&str> = folded_source
            .split(|c: char| c.is_whitespace() || c == '-')
            .filter(|t| !t.is_empty())
            .collect();
        let Some(&first_token) = raw_tokens.first() else { continue; };
        let escaped: Vec<String> = raw_tokens.iter().map(|t| regex::escape(t)).collect();
        compiled.push(CompiledRule {
            first_token: first_token.to_owned(),
            target: target.to_owned(),
            pattern: escaped.join(r"(?:\s*[,\-]\s*|\s+)"),
            regex: OnceLock::new(),
        });
    }
    let arc = Arc::new(compiled);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 8 {
            guard.remove(0);
        }
        guard.push((sig, Arc::clone(&arc)));
    }
    arc
}

// Compile each dictionary rule lazily once and cache across dictations.
pub fn corrections_many(texts: &[&str], rules: &[Rule]) -> Vec<String> {
    let active = compiled_rules(rules);
    if active.is_empty() {
        return texts.iter().map(|t| (*t).to_owned()).collect();
    }
    let build_folded = |text: &str| {
        let mut folded = String::with_capacity(text.len());
        let mut spans: Vec<(usize, usize, usize)> = Vec::with_capacity(text.len());
        for (start, c) in text.char_indices() {
            let end = start + c.len_utf8();
            for f in c.to_lowercase().map(fold_char) {
                spans.push((folded.len(), start, end));
                folded.push(f);
            }
        }
        (folded, spans)
    };
    let mut entries: Vec<(String, String, Vec<(usize, usize, usize)>)> = texts
        .iter()
        .map(|text| {
            let owned = (*text).to_owned();
            let (folded, spans) = build_folded(&owned);
            (owned, folded, spans)
        })
        .collect();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    for rule in active.iter() {
        // Prefilter before compiling the regex: most rules never appear in a short take.
        if !entries.iter().any(|(_, folded, _)| folded.contains(&rule.first_token)) {
            continue;
        }
        let Some(pattern) = rule
            .regex
            .get_or_init(|| regex::Regex::new(&rule.pattern).ok())
            .as_ref()
        else {
            continue;
        };
        for (output, folded, spans) in &mut entries {
            if !folded.contains(&rule.first_token) {
                continue;
            }
            let mut next = String::new();
            let mut previous = 0;
            for m in pattern.find_iter(folded) {
                let Ok(first) = spans.binary_search_by_key(&m.start(), |s| s.0) else { continue; };
                let last = match spans.binary_search_by_key(&m.end(), |s| s.0) { Ok(i) | Err(i) => i - 1 };
                let (from, to) = (spans[first].1, spans[last].2);
                if from < previous
                    || output[..from].chars().next_back().is_some_and(word)
                    || output[to..].chars().next().is_some_and(word)
                {
                    continue;
                }
                next.push_str(&output[previous..from]);
                next.push_str(&rule.target);
                previous = to;
            }
            if previous > 0 {
                next.push_str(&output[previous..]);
                *output = next;
                let (new_folded, new_spans) = build_folded(output);
                *folded = new_folded;
                *spans = new_spans;
            }
        }
    }
    entries.into_iter().map(|(output, _, _)| output).collect()
}
pub fn validate_rules(rules: &[Rule]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    let mut ids = std::collections::HashSet::new();
    if rules.len() > 5000 {
        return Err("Demasiadas correcciones".into());
    }
    for r in rules {
        let source = r.source.trim().to_lowercase();
        if source.is_empty()
            || r.target.trim().is_empty()
            || r.source.len() > 500
            || r.target.len() > 500
            || r.id.is_empty()
        {
            return Err("Correccion vacia o demasiado larga".into());
        }
        if source == r.target.trim().to_lowercase() {
            return Err("La correccion debe cambiar la palabra".into());
        }
        if !seen.insert(source) || !ids.insert(&r.id) {
            return Err("Ya existe una regla para esa palabra".into());
        }
    }
    Ok(())
}
pub fn prompt(rules: &[Rule]) -> String {
    let mut result =
        "Transcripcion fiel, con puntuacion. Vocabulario y ortografia preferida: ".to_owned();
    let mut active: Vec<_> = rules.iter().filter(|r| r.enabled).collect();
    active.sort_by_key(|r| std::cmp::Reverse(r.source.len()));
    for r in active {
        let hint = format!("{}; ", r.target.trim());
        if result.chars().count() + hint.chars().count() > 600 {
            continue;
        }
        result.push_str(&hint);
    }
    result
}
/// Transcribes a file and applies the dictionary (used by the audit tests; file
/// imports go through `file_transcribe`, which splits and falls back).
#[cfg_attr(not(test), allow(dead_code))]
pub async fn transcribe(
    path: &Path,
    settings: &Settings,
    rules: &[Rule],
) -> Result<String, String> {
    transcribe_inner(path, settings, rules, true).await
}
pub async fn transcribe_raw(
    path: &Path,
    settings: &Settings,
    rules: &[Rule],
) -> Result<String, String> {
    transcribe_inner(path, settings, rules, false).await
}
pub async fn transcribe_raw_wav_bytes(
    bytes: Vec<u8>,
    settings: &Settings,
    rules: &[Rule],
) -> Result<String, String> {
    if settings.transcription_engine == "local" {
        let local = settings.clone();
        let owned_rules = rules.to_vec();
        let text = tauri::async_runtime::spawn_blocking(move || {
            crate::local_asr::transcribe_bytes(&bytes, &local, &owned_rules)
        })
        .await
        .map_err(|e| e.to_string())??;
        crate::trace::mark("modelo local");
        return Ok(text);
    }
    let prepared = prepare_upload_bytes(
        bytes,
        "wav".into(),
        !crate::stt_providers::active_profile_is_subscription(settings),
    )
    .await?;
    let json = request_prepared(prepared, settings, rules, None).await?;
    let text = json
        .get("text")
        .and_then(|v| v.as_str())
        .ok_or("Groq no devolvio texto")?;
    Ok(text.to_owned())
}
async fn transcribe_inner(
    path: &Path,
    settings: &Settings,
    rules: &[Rule],
    apply: bool,
) -> Result<String, String> {
    if settings.transcription_engine == "local" {
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) {
            return Err("El motor local requiere audio WAV decodificado.".into());
        }
        let (path, local, owned_rules) = (path.to_owned(), settings.clone(), rules.to_vec());
        let text = tauri::async_runtime::spawn_blocking(move || crate::local_asr::transcribe(&path, &local, &owned_rules))
            .await
            .map_err(|e| e.to_string())??;
        crate::trace::mark("modelo local");
        return Ok(if apply { corrections(&text, rules) } else { text });
    }
    let json = request(path, settings, rules, false).await?;
    let text = json
        .get("text")
        .and_then(|v| v.as_str())
        .ok_or("Groq no devolvio texto")?;
    Ok(if apply {
        corrections(text, rules)
    } else {
        text.to_owned()
    })
}

pub async fn request(
    path: &Path,
    settings: &Settings,
    rules: &[Rule],
    word_times: bool,
) -> Result<serde_json::Value, String> {
    request_format(path, settings, rules, word_times.then_some("word")).await
}

pub async fn request_segments(path: &Path, settings: &Settings, rules: &[Rule]) -> Result<serde_json::Value, String> {
    if settings.transcription_engine == "local" {
        // Both live capture and saved video use mono WAV parts. The timing
        // parser applies dictionary corrections once, after recognition.
        let text = transcribe_raw(path, settings, rules).await?;
        return Ok(serde_json::json!({ "text": text, "segments": [] }));
    }
    request_format(path, settings, rules, Some("segment")).await
}

async fn request_format(path: &Path, settings: &Settings, rules: &[Rule], granularity: Option<&str>) -> Result<serde_json::Value, String> {
    let compress = !crate::stt_providers::active_profile_is_subscription(settings);
    let prepared = prepare_upload(path, compress).await?;
    request_prepared(prepared, settings, rules, granularity).await
}

#[derive(Clone, Default)]
struct PreparedUpload {
    bytes: Vec<u8>,
    extension: String,
    background: bool,
    silent: bool,
    /// The recording contains voice-like energy (see `has_speech`).
    speech: bool,
}

// Scoped to one immutable incremental part; never persists audio or credentials.
pub struct Upload {
    path: std::path::PathBuf,
    prepared: Option<PreparedUpload>,
}
impl Upload {
    pub fn new(path: &Path) -> Self {
        Self { path: path.to_path_buf(), prepared: None }
    }

    async fn prepare(&mut self) -> Result<&PreparedUpload, String> {
        if self.prepared.is_none() {
            // Incremental word-timestamp uploads never use subscription providers.
            self.prepared = Some(prepare_upload(&self.path, true).await?);
        }
        Ok(self.prepared.as_ref().unwrap())
    }

    pub async fn request(&mut self, settings: &Settings, rules: &[Rule], word_times: bool) -> Result<serde_json::Value, String> {
        let prepared = self.prepare().await?.clone();
        request_prepared(prepared, settings, rules, word_times.then_some("word")).await
    }
}

async fn prepare_upload(path: &Path, compress: bool) -> Result<PreparedUpload, String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    if ![
        "wav", "mp3", "m4a", "ogg", "webm", "flac", "mp4", "mpeg", "mpga",
    ]
    .contains(&ext.as_str())
    {
        return Err("Formato de audio no admitido".into());
    }
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|_| "No se pudo abrir el audio")?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > 24_000_000 {
        return Err(
            "Selecciona un archivo de audio de hasta 24 MB. El original no se modifica.".into(),
        );
    }
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|_| "No se pudo leer el audio")?;
    prepare_upload_bytes(bytes, ext, compress).await
}
async fn prepare_upload_bytes(bytes: Vec<u8>, ext: String, compress: bool) -> Result<PreparedUpload, String> {
    let (bytes, stationary_background, silent, speech) = if ext == "wav" {
        tauri::async_runtime::spawn_blocking(move || analyze_and_prepare_wav(bytes))
            .await
            .map_err(|_| "No se pudo preparar el envío. El audio original sigue guardado.".to_owned())?
    } else {
        // Imported mp3/m4a/... cannot be measured here; treat them as speech.
        (bytes, false, false, true)
    };
    if silent {
        return Ok(PreparedUpload { bytes: Vec::new(), extension: ext, background: false, silent: true, speech: false });
    }
    crate::trace::mark("voz detectada");
    let (bytes, ext) = if compress {
        let prepared = crate::lossless_upload::prepare(bytes, ext).await;
        crate::trace::mark("comprimido");
        prepared
    } else {
        // Subscription voice services take uncompressed PCM WAV directly.
        crate::trace::mark("wav directo");
        (bytes, ext)
    };
    if bytes.is_empty() {
        return Err("No se pudo preparar el envío. El audio original sigue guardado.".into());
    }
    Ok(PreparedUpload { bytes, extension: ext, background: stationary_background, silent: false, speech })
}

fn encode_f32_to_pcm16_wav_16k(pcm: &[f32]) -> Vec<u8> {
    let mut pcm_le = Vec::with_capacity(pcm.len() * 2);
    for &sample in pcm {
        let q = (sample * 32768.0).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        pcm_le.extend_from_slice(&q.to_le_bytes());
    }
    crate::audio::encode_pcm16_mono_wav(16_000, &pcm_le)
}

fn analyze_and_prepare_wav(mut bytes: Vec<u8>) -> (Vec<u8>, bool, bool, bool) {
    // Keep every nonzero sample and its original time coordinate. Long digital
    // silence at the end can make Whisper invent a closing phrase. This only
    // shortens the upload copy; it never filters recognized words or the source.
    crate::upload_tail::trim(&mut bytes);
    if let Some((sample_rate, pcm_le)) = crate::local_asr::pcm16_mono_slice(&bytes) {
        let stats = analyze_pcm16_mono(pcm_le, sample_rate);
        if stats.digital_silence {
            return (Vec::new(), false, true, false);
        }
        #[cfg(test)]
        let bypass_downsample = crate::lossless_upload::BENCHMARK_BYPASS.load(std::sync::atomic::Ordering::SeqCst);
        #[cfg(not(test))]
        let bypass_downsample = false;
        let downsample = !bypass_downsample && sample_rate > 16_000;
        let need_vad = crate::local_asr::speech_detector_ready();
        if need_vad || downsample {
            let pcm_16k = crate::local_asr::resample_le_i16_mono_to_16k(pcm_le, sample_rate);
            // Silero hears no voice (a bump, a click, room noise): send nothing, so Whisper
            // has no chance to invent "Gracias". Without the detector the checks below apply.
            if need_vad && crate::local_asr::speech_in_pcm(&pcm_16k) == Some(false) {
                return (Vec::new(), false, true, false);
            }
            // Groq Whisper resamples internally to 16 kHz mono; downsampling > 16 kHz audio
            // here gives ~3x faster FLAC encoding and ~3x smaller uploads while preserving timestamps.
            if downsample && !pcm_16k.is_empty() {
                bytes = encode_f32_to_pcm16_wav_16k(&pcm_16k);
            }
        }
        crate::upload_tail::pad_tail(&mut bytes);
        return (bytes, stats.stationary_background, false, stats.has_speech);
    }
    // Non-PCM16 or multi-channel WAV fallback (no 24 MB clone needed).
    if digital_silence(&bytes) {
        return (Vec::new(), false, true, false);
    }
    if crate::local_asr::contains_speech(&bytes) == Some(false) {
        return (Vec::new(), false, true, false);
    }
    let background = stationary_background(&bytes);
    let speech = has_speech(&bytes);
    (bytes, background, false, speech)
}

async fn request_prepared(mut prepared: PreparedUpload, settings: &Settings, rules: &[Rule], granularity: Option<&str>) -> Result<serde_json::Value, String> {
    if settings.transcription_engine == "local" {
        return Err("El modo local no permite enviar audio a un proveedor remoto.".into());
    }
    let profile = crate::stt_providers::active_profile(settings);
    let rotation = if profile.requires_key() {
        crate::key_pool::rotation(&profile.id)
    } else {
        Vec::new()
    };
    if rotation.len() <= 1 {
        return request_prepared_with(prepared, settings, rules, granularity, &profile, || {
            crate::stt_providers::resolve_auth_key(&profile)
        })
        .await;
    }
    // Several keys: the ready ones in order; when all of them rest, still try the
    // one that frees up first, in case the provider lifted the limit early.
    let mut attempts: Vec<(u8, String)> = rotation
        .iter()
        .filter(|(_, _, resting)| resting.is_none())
        .map(|(slot, key, _)| (*slot, key.clone()))
        .collect();
    if attempts.is_empty() {
        attempts.extend(rotation.first().map(|(slot, key, _)| (*slot, key.clone())));
    }
    let total = attempts.len();
    let mut last_error = String::new();
    for (index, (_slot, key)) in attempts.into_iter().enumerate() {
        let upload = if index + 1 < total { prepared.clone() } else { std::mem::take(&mut prepared) };
        match request_prepared_with(upload, settings, rules, granularity, &profile, || Ok(Some(key.clone()))).await {
            Ok(json) => return Ok(json),
            Err(error) if crate::key_pool::is_resting(&key) => {
                crate::trace::mark("clave en limite: se usa la siguiente");
                last_error = error;
            }
            Err(error) => return Err(error),
        }
    }
    let soonest = crate::key_pool::rotation(&profile.id)
        .into_iter()
        .filter_map(|(_, _, until)| until)
        .min();
    Err(match soonest {
        Some(until) => format!(
            "Todas tus claves de {} llegaron al límite de uso; la primera se libera {}. El audio original sigue disponible para reintentar.",
            profile.name,
            crate::key_pool::until_label(until)
        ),
        None => last_error,
    })
}

/// Sends one prepared upload to `profile`, reading the credential right before
/// the request (never earlier, never persisted) and applying the shared
/// hallucination filters and deterministic cleanup to the answer.
async fn request_prepared_with(
    prepared: PreparedUpload,
    settings: &Settings,
    rules: &[Rule],
    granularity: Option<&str>,
    profile: &crate::stt_providers::SttProfile,
    read_key: impl FnOnce() -> Result<Option<String>, String>,
) -> Result<serde_json::Value, String> {
    if prepared.silent {
        return Ok(serde_json::json!({"text":"","words":[],"segments":[]}));
    }
    profile.validate()?;
    let key = read_key()?;
    let http = client()?;
    let mut json = crate::stt_providers::transcribe_with_key(
        http,
        profile,
        key,
        prepared.bytes,
        &prepared.extension,
        &settings.language,
        rules,
        granularity,
    )
    .await?;
    crate::trace::mark("proveedor respondio");
    suppress_background_closing(&mut json, prepared.background);
    drop_silent_segments(&mut json);
    drop_phantom_text(&mut json, prepared.speech);
    if let Some(text) = json.get("text").and_then(|v| v.as_str()).map(str::to_owned) {
        let vocab: Vec<String> = rules
            .iter()
            .filter(|r| r.enabled && !r.target.trim().is_empty())
            .map(|r| r.target.trim().to_owned())
            .collect();
        let cleaned =
            crate::local_cleanup::clean_transcript(&text, &vocab, settings.spoken_formatting);
        if let Some(obj) = json.as_object_mut() {
            obj.insert("text".into(), serde_json::Value::String(cleaned));
        }
    }
    Ok(json)
}

#[inline]
fn fold_char(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        other => other,
    }
}

pub(crate) fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(fold_char)
        .collect()
}
pub(crate) fn letters(text: &str) -> String {
    fold(text).chars().filter(|c| c.is_alphanumeric()).collect()
}
// Phrases Whisper is known to produce from subtitle training data when nobody speaks.
fn known_hallucination(normalized: &str) -> bool {
    normalized.contains("amaraorg")
        || [
            "gracias", "graciasporver", "graciasporvermivideo", "suscribete", "suscribeteamicanal",
            "musica", "thankyou", "thanksforwatching", "thankyouforwatching", "music", "obrigado",
            "obrigadoporassistir", "s", "eh", "mm", "mmm", "ah",
        ]
        .contains(&normalized)
}
// Whisper's own decoding rule treats a window as silence when the model thinks
// there is no speech AND its tokens are low-confidence. Groq reports both.
fn silent_segment(segment: &serde_json::Value) -> bool {
    let no_speech = segment["no_speech_prob"].as_f64().unwrap_or(0.);
    let logprob = segment["avg_logprob"].as_f64().unwrap_or(0.);
    let text = letters(segment["text"].as_str().unwrap_or(""));
    (no_speech > 0.6 && logprob < -1.0)
        || (no_speech > 0.4 && known_hallucination(&text))
        || (no_speech > 0.8 && text.chars().count() <= 2)
}
struct PcmAnalysis {
    digital_silence: bool,
    stationary_background: bool,
    has_speech: bool,
}

// Single streaming pass over 16-bit mono PCM computing digital silence,
// 20 ms stationary-background modulation, and 30 ms voice-energy frames
// with zero Vec<f64> sample allocation.
fn analyze_pcm16_mono(pcm_le: &[u8], sample_rate: u32) -> PcmAnalysis {
    let total_samples = pcm_le.len() / 2;
    if total_samples == 0 {
        return PcmAnalysis {
            digital_silence: false,
            stationary_background: false,
            has_speech: false,
        };
    }
    let mut all_zero = true;

    let mut bg_possible = sample_rate >= 8000;
    let bg_size = (sample_rate / 50).max(1) as usize;
    let (mut bg_count, mut bg_sum, mut bg_sq, mut bg_windows) = (0usize, 0i64, 0i128, 0usize);
    let (mut bg_low, mut bg_high) = (f64::INFINITY, 0.0f64);
    let mut bg_boundary_zero = false;

    let sp_size = ((u64::from(sample_rate) * 3) / 100).max(1) as usize;
    let (mut sp_count, mut sp_sum, mut sp_sq) = (0usize, 0i64, 0i128);
    let mut levels = Vec::with_capacity(total_samples / sp_size);
    const INV_SCALE_SQ: f64 = 1.0 / (32768.0 * 32768.0);

    for pair in pcm_le.chunks_exact(2) {
        let s = i16::from_le_bytes([pair[0], pair[1]]);
        if s != 0 {
            all_zero = false;
        }
        let s64 = i64::from(s);
        let sq = i128::from(s64 * s64);

        if bg_possible {
            bg_sum += s64;
            bg_sq += sq;
            bg_count += 1;
            if bg_count == bg_size {
                // Ignore exact digital padding only at the boundaries. An internal
                // silent window is modulation, so it must still preserve speech.
                if bg_sq == 0 {
                    bg_boundary_zero |= bg_windows > 0;
                } else if bg_boundary_zero {
                    bg_possible = false;
                } else {
                    let n = bg_count as f64;
                    let var_num = (bg_count as i128) * bg_sq - i128::from(bg_sum) * i128::from(bg_sum);
                    let power = (var_num.max(0) as f64) / (n * n);
                    bg_low = bg_low.min(power);
                    bg_high = bg_high.max(power);
                    bg_windows += 1;
                }
                (bg_count, bg_sum, bg_sq) = (0, 0, 0);
            }
        }

        sp_sum += s64;
        sp_sq += sq;
        sp_count += 1;
        if sp_count == sp_size {
            let n = sp_count as f64;
            let var_num = (sp_count as i128) * sp_sq - i128::from(sp_sum) * i128::from(sp_sum);
            let rms = ((var_num.max(0) as f64) / (n * n) * INV_SCALE_SQ).sqrt();
            levels.push(rms);
            (sp_count, sp_sum, sp_sq) = (0, 0, 0);
        }
    }

    let stationary_background = if bg_possible {
        let tail_ok = if bg_count > 0 {
            let n = bg_count as f64;
            let var_num = (bg_count as i128) * bg_sq - i128::from(bg_sum) * i128::from(bg_sum);
            let tail_power = (var_num.max(0) as f64) / (n * n);
            !((bg_boundary_zero && bg_sq > 0) || tail_power > bg_high * 1.8)
        } else {
            true
        };
        tail_ok && bg_windows >= 5 && bg_high > 0.0 && bg_low > 0.0 && bg_high / bg_low < 1.8
    } else {
        false
    };

    let has_speech = if levels.is_empty() {
        false
    } else {
        let nth = levels.len() / 5;
        let (_, floor_val, _) = levels.select_nth_unstable_by(nth, f64::total_cmp);
        let floor = floor_val.max(0.002);
        let gate = 0.02f64.max(floor * 3.0);
        levels.iter().filter(|&&level| level > gate).count() >= 10
    };

    PcmAnalysis {
        digital_silence: all_zero,
        stationary_background,
        has_speech,
    }
}

// Voice evidence: at least ~0.3 s of 30 ms frames that are loud enough for
// speech and stand clearly above the recording's own noise floor. A fan, hum or
// open microphone never produces that, however Whisper labels its output.
fn has_speech(bytes: &[u8]) -> bool {
    if let Some((rate, pcm_le)) = crate::local_asr::pcm16_mono_slice(bytes) {
        return analyze_pcm16_mono(pcm_le, rate).has_speech;
    }
    let Ok(mut wav) = hound::WavReader::new(std::io::Cursor::new(bytes)) else { return true };
    let spec = wav.spec();
    if spec.channels != 1 || spec.bits_per_sample != 16 || spec.sample_format != hound::SampleFormat::Int { return true; }
    let size = ((u64::from(spec.sample_rate) * 3) / 100).max(1) as usize;
    let (mut count, mut sum, mut sq) = (0usize, 0i64, 0i128);
    let mut levels: Vec<f64> = Vec::new();
    const INV_SCALE_SQ: f64 = 1.0 / (32768.0 * 32768.0);
    for s in wav.samples::<i16>().filter_map(Result::ok) {
        let s64 = i64::from(s);
        sum += s64;
        sq += i128::from(s64 * s64);
        count += 1;
        if count == size {
            let n = count as f64;
            let var_num = (count as i128) * sq - i128::from(sum) * i128::from(sum);
            levels.push(((var_num.max(0) as f64) / (n * n) * INV_SCALE_SQ).sqrt());
            (count, sum, sq) = (0, 0, 0);
        }
    }
    if levels.is_empty() { return false; }
    let nth = levels.len() / 5;
    let (_, floor_val, _) = levels.select_nth_unstable_by(nth, f64::total_cmp);
    let floor = floor_val.max(0.002);
    let gate = 0.02f64.max(floor * 3.0);
    levels.iter().filter(|&&level| level > gate).count() >= 10
}
fn repeated_letters(normalized: &str) -> bool {
    let mut chars = normalized.chars();
    chars.next().is_some_and(|first| chars.all(|c| c == first))
}
// Whisper fills silence with subtitle credits, "Gracias" or strings like "ss.s".
// Drop a whole result made only of such phrases when the audio has no voice.
fn drop_phantom_text(json: &mut serde_json::Value, speech: bool) {
    if speech { return; }
    let text = letters(json["text"].as_str().unwrap_or(""));
    if text.is_empty() { return; }
    let phantom = known_hallucination(&text) || repeated_letters(&text) || text.chars().count() <= 3
        || json["text"].as_str().unwrap_or("").split(|c: char| ".,;!?¡¿\n".contains(c)).map(letters).filter(|s| !s.is_empty()).all(|s| known_hallucination(&s) || repeated_letters(&s));
    if phantom {
        json["text"] = serde_json::json!("");
        for key in ["segments", "words"] {
            if json.get(key).is_some() { json[key] = serde_json::json!([]); }
        }
    }
}
/// The same phantom rule for a plain transcript, given the WAV it came from.
pub(crate) fn drop_phantom(text: &str, wav: &[u8]) -> String {
    let mut json = serde_json::json!({ "text": text });
    drop_phantom_text(&mut json, has_speech(wav));
    json["text"].as_str().unwrap_or("").to_owned()
}
fn drop_silent_segments(json: &mut serde_json::Value) {
    if let Some(segments) = json.get("segments").and_then(|s| s.as_array()).cloned() {
        let total = segments.len();
        // A short final phrase after a pause often trips the silence thresholds,
        // so protect the last segment unless it is a known hallucination.
        let (kept, dropped): (Vec<_>, Vec<_>) =
            segments
                .into_iter()
                .enumerate()
                .partition(|(index, segment)| {
                    let protected = index + 1 == total && {
                        let normalized = letters(segment["text"].as_str().unwrap_or(""));
                        normalized.chars().count() > 2 && !known_hallucination(&normalized)
                    };
                    protected || !silent_segment(segment)
                });
        let kept: Vec<_> = kept.into_iter().map(|(_, segment)| segment).collect();
        let dropped: Vec<_> = dropped.into_iter().map(|(_, segment)| segment).collect();
        if !dropped.is_empty() {
            let text: String = kept.iter().filter_map(|s| s["text"].as_str()).collect();
            json["text"] = serde_json::json!(text.trim());
            let ranges: Vec<(f64, f64)> = dropped
                .iter()
                .filter_map(|s| Some((s["start"].as_f64()?, s["end"].as_f64()?)))
                .collect();
            if let Some(words) = json.get("words").and_then(|w| w.as_array()).cloned() {
                json["words"] = serde_json::json!(words
                    .into_iter()
                    .filter(|w| {
                        let mid = (w["start"].as_f64().unwrap_or(-1.) + w["end"].as_f64().unwrap_or(-1.)) / 2.;
                        !ranges.iter().any(|(a, b)| mid >= *a && mid <= *b)
                    })
                    .collect::<Vec<_>>());
            }
            json["segments"] = serde_json::json!(kept);
        }
    }
    // A lone letter ("S", "Y") is never a real dictation; it is noise read as speech.
    if letters(json["text"].as_str().unwrap_or("")).chars().count() <= 1 {
        json["text"] = serde_json::json!("");
        for key in ["segments", "words"] {
            if json.get(key).is_some() { json[key] = serde_json::json!([]); }
        }
    }
}

fn suppress_background_closing(json: &mut serde_json::Value, background: bool) {
    let normalized: String=json["text"].as_str().unwrap_or("").chars().filter(|c|c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    if background && normalized == "gracias" {
        json["text"]=serde_json::json!("");
        for key in ["segments","words"] {if json.get(key).is_some(){json[key]=serde_json::json!([]);}}
    }
}

fn stationary_background(bytes: &[u8]) -> bool {
    if let Some((rate, pcm_le)) = crate::local_asr::pcm16_mono_slice(bytes) {
        return analyze_pcm16_mono(pcm_le, rate).stationary_background;
    }
    let Ok(mut wav)=hound::WavReader::new(std::io::Cursor::new(bytes)) else{return false};
    let spec=wav.spec();
    if spec.channels!=1 || spec.bits_per_sample!=16 || spec.sample_format!=hound::SampleFormat::Int || spec.sample_rate<8000 {return false;}
    let size=(spec.sample_rate/50) as usize; // 20ms windows, no resampling or model.
    let (mut count,mut sum,mut squares,mut windows)=(0usize,0f64,0f64,0usize);
    let (mut low,mut high)=(f64::INFINITY,0f64);
    let mut boundary_zero = false;
    for sample in wav.samples::<i16>() {
        let Ok(sample)=sample else{return false};let sample=f64::from(sample);
        sum+=sample;squares+=sample*sample;count+=1;
        if count==size {
            // Ignore exact digital padding only at the boundaries. An internal
            // silent window is modulation, so it must still preserve speech.
            if squares == 0. {
                boundary_zero |= windows > 0;
                (count,sum,squares)=(0,0.,0.);
                continue;
            }
            if boundary_zero { return false; }
            let power=(squares/count as f64-(sum/count as f64).powi(2)).max(0.);
            low=low.min(power);high=high.max(power);windows+=1;
            (count,sum,squares)=(0,0.,0.);
        }
    }
    // Any quiet/short/unsupported/ambiguous signal is kept. This is intentionally
    // narrower than VAD: it does not remove words or trim the user's recording.
    if count>0 && ((boundary_zero && squares>0.) || squares/count as f64-(sum/count as f64).powi(2)>high*1.8){return false;}
    windows>=5 && high>0. && low>0. && high/low<1.8
}

// Exact digital zero only: do not classify quiet speech or noise as silence.
fn digital_silence(bytes:&[u8])->bool {
    if let Some((_, pcm_le)) = crate::local_asr::pcm16_mono_slice(bytes) {
        return pcm_le.len() >= 2 && pcm_le.iter().all(|&b| b == 0);
    }
    let Ok(mut reader)=hound::WavReader::new(std::io::Cursor::new(bytes)) else{return false;};
    if reader.duration()==0{return false;}
    match reader.spec().sample_format {
        hound::SampleFormat::Int=>reader.samples::<i32>().all(|s|matches!(s,Ok(0))),
        hound::SampleFormat::Float=>reader.samples::<f32>().all(|s|s.is_ok_and(|v|v==0.)),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn performance_incremental_upload_is_prepared_once_and_retains_original_bytes() {
        let path = std::env::temp_dir().join(format!("whispera-upload-reuse-{}.wav", uuid::Uuid::new_v4()));
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = hound::WavWriter::new(&mut cursor, hound::WavSpec {
                channels: 1, sample_rate: 16000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int,
            }).unwrap();
            for i in 0..16000 { writer.write_sample(if (i / 1600) % 2 == 0 { 0i16 } else { 1000 }).unwrap(); }
            writer.finalize().unwrap();
        }
        let original = cursor.into_inner();
        std::fs::write(&path, &original).unwrap();
        let retained = tauri::async_runtime::block_on(async {
            let mut upload = Upload::new(&path);
            let mut expected = original.clone();
            crate::upload_tail::pad_tail(&mut expected);
            let prepared = upload.prepare().await.unwrap();
            assert_eq!(prepared.bytes, expected);
            assert_eq!(prepared.bytes.len(), original.len() + 16_000);
            assert!(prepared.bytes[original.len()..].iter().all(|byte| *byte == 0));
            assert!(!prepared.silent && !prepared.background);
            std::fs::remove_file(&path).unwrap();
            let mut outcomes = Vec::new();
            for _ in 0..3 { outcomes.push(upload.prepare().await.map(|next| next.bytes == expected)); }
            outcomes
        });
        assert_eq!(retained, vec![Ok(true); 3], "Retry preparation must not reopen or change immutable audio");
    }

    #[test]
    fn prepared_attempts_preserve_payload_options_sanitization_and_fresh_credentials() {
        use std::io::{BufRead, BufReader, Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", server.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for attempt in 0..3 {
                let (mut stream, _) = server.accept().unwrap();
                stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut input = BufReader::new(stream.try_clone().unwrap());
                let mut headers = String::new();
                let mut length = None;
                loop {
                    let mut line = String::new();
                    assert!(input.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" { break; }
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                        length = Some(value.trim().parse::<usize>().unwrap());
                    }
                    headers.push_str(&line);
                }
                let mut body = vec![0; length.unwrap()];
                input.read_exact(&mut body).unwrap();
                requests.push((headers, body));
                let status = if attempt < 2 { "500 Internal Server Error" } else { "200 OK" };
                let body = r#"{"text":"Gracias.","words":[{"word":"Gracias.","start":0,"end":1}]}"#;
                write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
            requests
        });
        let settings = Settings { language: "es".into(), ..Default::default() };
        let rules = vec![rule("whisper", "Whispera")];
        let payload = b"synthetic immutable payload".to_vec();
        let mut reads = 0;
        tauri::async_runtime::block_on(async {
            for attempt in 0..3 {
                let prepared = PreparedUpload { bytes: payload.clone(), extension: "wav".into(), background: true, silent: false, speech: false };
                let mut profile = crate::stt_providers::groq_preset(&settings.model);
                profile.id = "fixture".into();
                profile.base_url = url.clone();
                let result = request_prepared_with(prepared, &settings, &rules, Some("word"), &profile, || {
                    reads += 1;
                    Ok(Some(format!("synthetic-key-{reads}")))
                }).await;
                if attempt < 2 { assert!(result.unwrap_err().contains("HTTP 500")); }
                else { let result = result.unwrap(); assert_eq!(result["text"], ""); assert_eq!(result["words"], serde_json::json!([])); }
            }
        });
        assert_eq!(reads, 3);
        for (index, (headers, body)) in worker.join().unwrap().iter().enumerate() {
            assert!(headers.to_lowercase().contains(&format!("authorization: bearer synthetic-key-{}", index + 1)));
            assert!(body.windows(payload.len()).any(|window| window == payload));
            let body = String::from_utf8_lossy(body);
            for value in ["audio.wav", &settings.model, "verbose_json", "timestamp_granularities[]", "word", "temperature", "language", "es", "Whispera"] {
                assert!(body.contains(value), "Missing request field: {value}");
            }
        }
    }
    #[test]
    fn stationary_noise_with_digital_boundary_padding_is_still_background() {
        let mut bytes=std::io::Cursor::new(Vec::new());
        let spec=hound::WavSpec{channels:1,sample_rate:16000,bits_per_sample:16,sample_format:hound::SampleFormat::Int};
        let mut writer=hound::WavWriter::new(&mut bytes,spec).unwrap();
        for _ in 0..3200 {writer.write_sample(0i16).unwrap();}
        let mut seed=13u32;
        for _ in 0..32000 {seed=seed.wrapping_mul(1664525).wrapping_add(1013904223);writer.write_sample(((seed>>16)%161) as i16-80).unwrap();}
        for _ in 0..3200 {writer.write_sample(0i16).unwrap();}
        writer.finalize().unwrap();
        assert!(stationary_background(bytes.get_ref()));
    }
    #[test]
    #[ignore = "Explicit synthetic-only probe for repeated speech and genuine thanks; no microphone or profile writes"]
    fn synthetic_thanks_probe() {
        let root=std::path::PathBuf::from(std::env::var_os("WHISPERA_THANKS_FIXTURES").expect("Synthetic fixtures"));
        let manifest:serde_json::Value=serde_json::from_slice(&std::fs::read(root.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["syntheticOnly"],true);
        crate::upload_tail::BENCHMARK_BYPASS.store(std::env::var("WHISPERA_THANKS_BASELINE").as_deref()==Ok("1"),std::sync::atomic::Ordering::SeqCst);
        crate::lossless_upload::configure(Path::new(env!("CARGO_MANIFEST_DIR")).join(if cfg!(windows){"../node_modules/ffmpeg-static/ffmpeg.exe"}else{"../node_modules/ffmpeg-static/ffmpeg"}));
        let files=std::env::var("WHISPERA_THANKS_FILES").expect("Explicit fixture names");
        let output=std::path::PathBuf::from(std::env::var_os("WHISPERA_THANKS_RESULTS").expect("Output"));
        let mut rows=vec![];
        tauri::async_runtime::block_on(async {
            for file in files.split(',') {
                assert!(file.ends_with(".wav")&&!file.contains(['/', '\\']));
                let mut settings=Settings::default();
                if let Ok(model)=std::env::var("WHISPERA_THANKS_MODEL") {settings.model=model;}
                let granularity=std::env::var("WHISPERA_THANKS_GRANULARITY").unwrap_or_else(|_|"word".into());
                let began=std::time::Instant::now();
                let response=request_format(&root.join(file),&settings,&[],if granularity=="json"{None}else{Some(&granularity)}).await.unwrap();
                rows.push(serde_json::json!({"file":file,"model":settings.model,"granularity":granularity,"elapsedMs":began.elapsed().as_secs_f64()*1000.,"response":response}));
                std::fs::write(&output,serde_json::to_vec_pretty(&rows).unwrap()).unwrap();
                eprintln!("Synthetic {file}: {:.1} ms",rows.last().unwrap()["elapsedMs"].as_f64().unwrap());
            }
        });
        if std::env::var("WHISPERA_THANKS_VALIDATE").as_deref()==Ok("1") {
            for row in &rows {
                let case=manifest["cases"].as_array().unwrap().iter().find(|case|case["file"]==row["file"]).expect("Reference case");
                let expected=case["expectedThanksCount"].as_u64().unwrap() as usize;
                let actual=row["response"]["text"].as_str().unwrap().split_whitespace().filter(|word|word.chars().filter(|c|c.is_alphanumeric()).collect::<String>().to_lowercase()=="gracias").count();
                assert_eq!(actual,expected,"Wrong thanks count: {}",row["file"]);
            }
        }
    }
    #[test]
    fn stationary_background_filter_preserves_voice_and_real_thanks() {
        let mut noise=serde_json::json!({"text":" Gracias.","segments":[{"text":" Gracias."}],"duration":3});
        suppress_background_closing(&mut noise,true);assert_eq!(noise["text"],"");assert_eq!(noise["segments"],serde_json::json!([]));assert_eq!(noise["duration"],3);
        for (text,background) in [("Gracias.",false),("Gracias por ayudarme.",true),("Esta es mi voz",true)] {
            let mut result=serde_json::json!({"text":text});suppress_background_closing(&mut result,background);assert_eq!(result["text"],text);
        }
        for rate in [8000,16000,44100,48000,96000] {
            let mut bytes=std::io::Cursor::new(Vec::new());let mut seed=71u32;
            {let mut writer=hound::WavWriter::new(&mut bytes,hound::WavSpec{channels:1,sample_rate:rate,bits_per_sample:16,sample_format:hound::SampleFormat::Int}).unwrap();
            for _ in 0..rate*2{seed=seed.wrapping_mul(1664525).wrapping_add(1013904223);writer.write_sample(((seed>>16)%161) as i16-80).unwrap();}writer.finalize().unwrap();}
            assert!(stationary_background(bytes.get_ref()),"stationary microphone noise at {rate}");
        }
        assert!(!stationary_background(b"invalid"));
    }
    #[test]
    fn quiet_modulated_signal_is_not_stationary_noise() {
        for level in [2.,8.,32.,1000.] {
            let mut bytes=std::io::Cursor::new(Vec::new());
            {let mut writer=hound::WavWriter::new(&mut bytes,hound::WavSpec{channels:1,sample_rate:16000,bits_per_sample:16,sample_format:hound::SampleFormat::Int}).unwrap();
            for i in 0..32000{let envelope=if (i/1600)%3==0{0.}else{1.};let sample=(level*envelope*(i as f64*0.1).sin()).round() as i16;writer.write_sample(sample).unwrap();}writer.finalize().unwrap();}
            assert!(!stationary_background(bytes.get_ref()),"quiet modulation at amplitude {level}");
        }
    }
    #[test]
    #[ignore = "Local CPU benchmark over synthetic 20-second PCM; no network or devices"]
    fn background_guard_latency() {
        let mut bytes=std::io::Cursor::new(Vec::new());let mut seed=13u32;
        {let mut writer=hound::WavWriter::new(&mut bytes,hound::WavSpec{channels:1,sample_rate:48000,bits_per_sample:16,sample_format:hound::SampleFormat::Int}).unwrap();for _ in 0..960000{seed=seed.wrapping_mul(1664525).wrapping_add(1013904223);writer.write_sample(((seed>>16)%161) as i16-80).unwrap();}writer.finalize().unwrap();}
        let mut times=vec![];for _ in 0..21{let start=std::time::Instant::now();assert!(stationary_background(std::hint::black_box(bytes.get_ref())));times.push(start.elapsed().as_secs_f64()*1000.);}
        times.sort_by(f64::total_cmp);eprintln!("Background guard: synthetic 20s 48000Hz mono PCM, 21 trials; median={:.3}ms min={:.3}ms max={:.3}ms",times[10],times[0],times[20]);
    }
    #[test]
    #[ignore = "Explicit authorization: sends only locally generated synthetic voice/noise to Groq"]
    fn synthetic_silence_and_quiet_voice() {
        let root=std::path::PathBuf::from(std::env::var("WHISPERA_SILENCE_QA").expect("Synthetic fixture directory required"));
        let phase=std::env::var("WHISPERA_SILENCE_PHASE").unwrap_or_else(|_|"probe".into());
        let mut report=vec![];
        tauri::async_runtime::block_on(async {
            for model in ["whisper-large-v3-turbo","whisper-large-v3"] {
                for file in ["noise-low.wav","noise-room.wav","hum.wav","voice.wav","voice-quiet.wav","voice-thanks.wav"] {
                    let mut settings=Settings::default();settings.model=model.into();settings.language="es".into();
                    let start=std::time::Instant::now();
                    let result=request_segments(&root.join(file),&settings,&[]).await.unwrap();
                    report.push(serde_json::json!({"model":model,"file":file,"ms":start.elapsed().as_secs_f64()*1000.,"response":result}));
                }
            }
        });
        std::fs::write(root.join(format!("{phase}.json")),serde_json::to_vec_pretty(&report).unwrap()).unwrap();
        if phase=="validated" {
            for row in &report {
                let text=row["response"]["text"].as_str().unwrap().to_lowercase();
                if row["file"].as_str().unwrap().starts_with("voice") {assert!(text.contains("gracias")&&(row["file"]=="voice-thanks.wav"||text.contains("palabras")),"Quiet speech was lost: {row}");}
                else {assert!(text.trim().is_empty(),"Non-speech hallucination: {row}");}
            }
        }
    }
    #[test]
    fn exact_silence_never_suppresses_even_one_quiet_sample() {
        for value in [0i16,1,-1,100] {
            let mut bytes=std::io::Cursor::new(Vec::new());
            {let mut writer=hound::WavWriter::new(&mut bytes,hound::WavSpec{channels:1,sample_rate:16000,bits_per_sample:16,sample_format:hound::SampleFormat::Int}).unwrap();
            for _ in 0..16000{writer.write_sample(0i16).unwrap();}writer.write_sample(value).unwrap();writer.finalize().unwrap();}
            assert_eq!(digital_silence(bytes.get_ref()),value==0);
        }
        assert!(!digital_silence(b"bad wav"));
    }
    #[test]
    fn transcription_transport_reuses_connection_without_reusing_credentials() {
        use std::{io::{BufRead, BufReader, Write}, net::TcpListener,
            sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering}}, time::{Duration, Instant}};
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        let url=format!("http://{}/fixture",listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let completed=Arc::new(AtomicUsize::new(0));
        let headers=Arc::new(Mutex::new(Vec::new()));
        let done=completed.clone();let observed=headers.clone();
        let server=std::thread::spawn(move|| {
            let deadline=Instant::now()+Duration::from_secs(5);
            let mut connections=0;let mut workers=vec![];
            while done.load(Ordering::SeqCst)<2 && Instant::now()<deadline {
                match listener.accept() {
                    Ok((mut socket,_))=> {
                        connections+=1;let done=done.clone();let observed=observed.clone();
                        workers.push(std::thread::spawn(move|| {
                            // Accepted sockets inherit nonblocking mode on Windows.
                            socket.set_nonblocking(false).unwrap();
                            socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                            let mut reader=BufReader::new(socket.try_clone().unwrap());
                            while done.load(Ordering::SeqCst)<2 {
                                let mut request=String::new();
                                loop {
                                    let mut line=String::new();
                                    if reader.read_line(&mut line).unwrap_or(0)==0 {return;}
                                    if line=="\r\n" {break;}
                                    request.push_str(&line);
                                }
                                observed.lock().unwrap().push(request.to_lowercase());
                                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\nok").unwrap();
                                done.fetch_add(1,Ordering::SeqCst);
                            }
                        }));
                    }
                    Err(e) if e.kind()==std::io::ErrorKind::WouldBlock=>std::thread::sleep(Duration::from_millis(5)),
                    Err(e)=>panic!("Local fixture: {e}"),
                }
            }
            for worker in workers {worker.join().unwrap();}connections
        });
        tauri::async_runtime::block_on(async {
            for token in ["first","second"] {
                let body=client().unwrap().get(&url).bearer_auth(token).timeout(Duration::from_secs(3))
                    .send().await.unwrap().text().await.unwrap();
                assert_eq!(body,"ok");
                // Hyper returns the consumed connection to its pool asynchronously.
                // Real dictations are separated by microphone recording time.
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let connections=server.join().unwrap();
        let requests=headers.lock().unwrap();
        assert_eq!(connections,1,"successive requests should share the local TCP connection: {requests:?}");
        assert!(requests[0].contains("authorization: bearer first"));
        assert!(requests[1].contains("authorization: bearer second"));
    }
    fn rule(source: &str, target: &str) -> Rule {
        Rule {
            id: source.into(),
            source: source.into(),
            target: target.into(),
            enabled: true,
        }
    }
    #[test]
    fn longest_rules_and_punctuation_keep_original_boundaries() {
        let rules = vec![
            rule("foo", "short"),
            rule("foo bar", "long"),
            rule("C++", "C plus plus"),
        ];
        assert_eq!(
            corrections("foo bar, foo! C++ XC++ C++x", &rules),
            "long, short! C plus plus XC++ C++x"
        );
    }
    #[test]
    fn dictionary_ignores_accents_and_phrase_separators() {
        let rules = vec![rule("wispera", "Whispera"), rule("cloud code", "Claude Code"), rule("árbol", "Árbol")];
        assert_eq!(
            corrections("Abrí Wíspera y WISPERA. Uso cloud-code, Cloud, code y cloud   code. arbol", &rules),
            "Abrí Whispera y Whispera. Uso Claude Code, Claude Code y Claude Code. Árbol"
        );
        assert_eq!(corrections("wisperas y awispera", &rules), "wisperas y awispera");
    }
    #[test]
    fn stray_spaces_in_saved_rules_still_match_at_sentence_edges() {
        let rules = vec![rule("grok ", " Groq")];
        assert_eq!(corrections("Uso grok. Y grok, otra vez grok", &rules), "Uso Groq. Y Groq, otra vez Groq");
    }
    fn synthetic_wav(seconds: f64, sample: impl Fn(usize, u32) -> f64) -> Vec<u8> {
        let rate = 16000;
        let mut bytes = std::io::Cursor::new(Vec::new());
        {
            let mut w = hound::WavWriter::new(&mut bytes, hound::WavSpec { channels: 1, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).unwrap();
            for i in 0..(seconds * rate as f64) as usize { w.write_sample((sample(i, rate) * 32767.).clamp(-32768., 32767.) as i16).unwrap(); }
            w.finalize().unwrap();
        }
        bytes.into_inner()
    }
    #[test]
    fn open_microphone_noise_is_not_speech_but_voice_is() {
        let mut seed = 9u32;
        let mut noise = || { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); ((seed >> 16) as f64 / 65535. - 0.5) * 0.02 };
        let fan: Vec<f64> = (0..48000).map(|_| noise()).collect();
        assert!(!has_speech(&synthetic_wav(3., |i, _| fan[i])), "steady room noise");
        assert!(!has_speech(&synthetic_wav(3., |_, _| 0.)), "digital silence");
        let clicks = synthetic_wav(3., |i, rate| if i % (rate as usize / 2) < 80 { 0.4 } else { fan[i] });
        assert!(!has_speech(&clicks), "a few keyboard clicks are not speech");
        // Syllables: a 180 Hz voiced tone switched on and off four times a second.
        let voice = synthetic_wav(3., |i, rate| { let t = i as f64 / rate as f64; let on = (t * 4.).fract() < 0.6; fan[i] + if on { 0.15 * (t * 180. * 6.283).sin() } else { 0. } });
        assert!(has_speech(&voice), "voice-like syllables");
        let quiet = synthetic_wav(3., |i, rate| { let t = i as f64 / rate as f64; fan[i] * 0.2 + if (t * 4.).fract() < 0.6 { 0.04 * (t * 180. * 6.283).sin() } else { 0. } });
        assert!(has_speech(&quiet), "quiet but real speech");
    }
    #[test]
    fn phantom_results_without_voice_are_removed_and_real_words_stay() {
        for phantom in [" Gracias.", " ss.s", "¡Gracias por ver!", " Subtítulos realizados por la comunidad de Amara.org", " Mmm.", " Gracias. Gracias.", " S"] {
            let mut json = serde_json::json!({"text": phantom, "segments": [{"text": phantom}]});
            drop_phantom_text(&mut json, false);
            assert_eq!(json["text"], "", "{phantom}");
            assert_eq!(json["segments"], serde_json::json!([]));
        }
        let mut real = serde_json::json!({"text": " Gracias."});
        drop_phantom_text(&mut real, true);
        assert_eq!(real["text"], " Gracias.", "a spoken thanks stays when there is voice");
        let mut sentence = serde_json::json!({"text": " Mandale el archivo a Juan."});
        drop_phantom_text(&mut sentence, false);
        assert_eq!(sentence["text"], " Mandale el archivo a Juan.", "ordinary words are never removed by this rule");
    }
    #[test]
    fn noise_segments_and_lone_letters_are_dropped_but_speech_stays() {
        let mut json = serde_json::json!({"text":" Hola, esto es real. Subtítulos realizados por la comunidad de Amara.org S","segments":[
            {"start":0.0,"end":2.0,"text":" Hola, esto es real.","no_speech_prob":0.02,"avg_logprob":-0.2},
            {"start":2.0,"end":5.0,"text":" Subtítulos realizados por la comunidad de Amara.org","no_speech_prob":0.5,"avg_logprob":-0.4},
            {"start":5.0,"end":6.0,"text":" S","no_speech_prob":0.7,"avg_logprob":-1.3}],
            "words":[{"word":"Hola","start":0.1,"end":0.4},{"word":"real","start":1.2,"end":1.6},{"word":"Subtítulos","start":2.1,"end":2.9},{"word":"S","start":5.2,"end":5.4}]});
        drop_silent_segments(&mut json);
        assert_eq!(json["text"], "Hola, esto es real.");
        assert_eq!(json["words"].as_array().unwrap().len(), 2);
        let mut lone = serde_json::json!({"text":" S."});
        drop_silent_segments(&mut lone);
        assert_eq!(lone["text"], "");
        let mut quiet_but_confident = serde_json::json!({"text":" Gracias.","segments":[{"start":0.0,"end":1.0,"text":" Gracias.","no_speech_prob":0.1,"avg_logprob":-0.3}]});
        drop_silent_segments(&mut quiet_but_confident);
        assert_eq!(quiet_but_confident["text"], " Gracias.");
        let mut quiet_final_phrase = serde_json::json!({"text":" Hola, esto es real. Ya está.","segments":[
            {"start":0.0,"end":2.0,"text":" Hola, esto es real.","no_speech_prob":0.02,"avg_logprob":-0.2},
            {"start":2.0,"end":3.0,"text":" Ya está.","no_speech_prob":0.7,"avg_logprob":-1.3}]});
        drop_silent_segments(&mut quiet_final_phrase);
        assert!(quiet_final_phrase["text"].as_str().unwrap().contains("Ya está"));
        assert_eq!(quiet_final_phrase["segments"].as_array().unwrap().len(), 2);
    }
    #[test]
    fn rules_reject_duplicates_and_noops() {
        assert!(validate_rules(&[rule("Groq", "Groq")]).is_err());
        assert!(validate_rules(&[rule("grok", "Groq"), rule(" GROK ", "Otro")]).is_err());
        assert!(validate_rules(&[rule("grok", "Groq")]).is_ok());
    }
    #[test]
    fn prompt_contains_active_dictionary_with_bounded_unicode() {
        let mut disabled = rule("wrong", "Excluded");
        disabled.enabled = false;
        let rules = vec![
            rule("grok", "Groq"),
            disabled,
            rule("huge", &"ñ".repeat(900)),
        ];
        let p = prompt(&rules);
        assert!(p.contains("Groq"));
        assert!(!p.contains("Excluded"));
        assert!(p.chars().count() <= 600);
    }
    #[test]
    fn corrections_respect_words_and_literals() {
        let r = Rule {
            id: "1".into(),
            source: "grok".into(),
            target: "Groq $1".into(),
            enabled: true,
        };
        assert_eq!(corrections("GROK grokking", &[r]), "Groq $1 grokking");
    }
}
