//! Pluggable Speech-to-Text (STT) provider profiles and HTTP adapters.
//!
//! Supports:
//! - OpenAI-compatible `/v1/audio/transcriptions` endpoints (Groq, OpenAI
//!   including `gpt-4o-transcribe`, Mistral, Fireworks, proxies, and local
//!   HTTP servers like `whisper-server` / `faster-whisper-server` / `speaches`)
//! - Deepgram (`/v1/listen`, Nova-3 / Nova-2)
//! - ElevenLabs (`/v1/speech-to-text`, Scribe v2 / v1)
//!
//! Credentials are stored exclusively in the OS keyring (Windows Credential
//! Manager / macOS Keychain) and cached in-process; keys are never persisted
//! in SQLite, settings JSON, or diagnostic logs.
use crate::storage::{Rule, Settings};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::multipart;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

pub const DEFAULT_GROQ_ID: &str = "groq";
pub const DEFAULT_GROQ_BASE_URL: &str = "https://api.groq.com/openai/v1";
pub(crate) const KEYRING_SERVICE: &str = "Whispera.Desktop.Preview";
const MAX_PROFILES: usize = 32;
const MAX_EXTRA_HEADERS: usize = 16;
const MAX_REDIRECTS: usize = 3;
/// Hop-by-hop and framing headers reqwest owns; a profile must never override them.
const RESERVED_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "content-type",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "proxy-connection",
    "te",
    "trailer",
    "upgrade",
    "expect",
];
/// Header names that look like credentials. Extra headers are stored in plain
/// settings (SQLite), so secrets must go through the keyring-backed key field.
const SECRET_HEADER_HINTS: &[&str] = &[
    "auth", "key", "token", "secret", "cookie", "password", "passwd", "session", "signature",
    "credential",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttProviderKind {
    OpenaiCompat,
    Deepgram,
    Elevenlabs,
    Codex,
    Claude,
}

pub fn is_subscription_kind(kind: &SttProviderKind) -> bool {
    matches!(kind, SttProviderKind::Codex | SttProviderKind::Claude)
}

impl Default for SttProviderKind {
    fn default() -> Self {
        Self::OpenaiCompat
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttAuthMode {
    Bearer,
    Token,
    XiApiKey,
    Header,
    None,
}

impl Default for SttAuthMode {
    fn default() -> Self {
        Self::Bearer
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SttProfile {
    pub id: String,
    pub name: String,
    pub kind: SttProviderKind,
    pub base_url: String,
    pub model: String,
    pub auth_mode: SttAuthMode,
    /// Custom header name used when `auth_mode == SttAuthMode::Header` (e.g. `api-key` for Azure).
    pub auth_header: String,
    pub extra_headers: BTreeMap<String, String>,
    /// `"auto"`, `"verbose_json"`, `"json"` or `"text"`.
    pub response_format: String,
    pub timeout_secs: u64,
}

impl Default for SttProfile {
    fn default() -> Self {
        groq_preset("whisper-large-v3-turbo")
    }
}

pub fn groq_preset(model: &str) -> SttProfile {
    SttProfile {
        id: DEFAULT_GROQ_ID.into(),
        name: "Groq".into(),
        kind: SttProviderKind::OpenaiCompat,
        base_url: DEFAULT_GROQ_BASE_URL.into(),
        model: if model.trim().is_empty() {
            "whisper-large-v3-turbo".into()
        } else {
            model.trim().to_owned()
        },
        auth_mode: SttAuthMode::Bearer,
        auth_header: String::new(),
        extra_headers: BTreeMap::new(),
        response_format: "auto".into(),
        timeout_secs: 120,
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SttProfileStatus {
    pub id: String,
    pub has_key: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SttTestResult {
    pub ok: bool,
    pub status: u16,
    pub latency_ms: u64,
    pub message: String,
}

fn key_cache() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn keyring_account_for(profile_id: &str) -> String {
    keyring_account(profile_id)
}

fn keyring_account(profile_id: &str) -> String {
    if profile_id == DEFAULT_GROQ_ID {
        "groq".into()
    } else {
        format!("stt:{profile_id}")
    }
}

pub fn keyring_entry(profile_id: &str) -> Result<keyring::Entry, String> {
    validate_profile_id(profile_id)?;
    keyring::Entry::new(KEYRING_SERVICE, &keyring_account(profile_id))
        .map_err(|_| "No se pudo abrir el almacen seguro de credenciales del sistema".into())
}

pub fn read_key(profile_id: &str) -> Result<String, String> {
    if let Ok(guard) = key_cache().lock() {
        if let Some(key) = guard.get(profile_id) {
            return Ok(key.clone());
        }
    }
    let key = keyring_entry(profile_id)?
        .get_password()
        .map_err(|_| {
            if profile_id == DEFAULT_GROQ_ID {
                "Configura la clave de Groq en Transcripcion".to_owned()
            } else {
                format!("Configura la clave API del proveedor '{profile_id}' en Transcripcion")
            }
        })?;
    if let Ok(mut guard) = key_cache().lock() {
        guard.insert(profile_id.to_owned(), key.clone());
    }
    Ok(key)
}

pub fn has_key(profile_id: &str) -> bool {
    read_key(profile_id).is_ok_and(|k| !k.trim().is_empty())
}

pub fn save_key(profile_id: &str, key: &str) -> Result<(), String> {
    let trimmed = key.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 || trimmed.chars().any(char::is_whitespace) {
        return Err("La clave API no es valida".into());
    }
    keyring_entry(profile_id)?
        .set_password(trimmed)
        .map_err(|_| "El sistema no pudo guardar la credencial de forma segura".to_owned())?;
    if let Ok(mut guard) = key_cache().lock() {
        guard.insert(profile_id.to_owned(), trimmed.to_owned());
    }
    Ok(())
}

pub fn delete_key(profile_id: &str) -> Result<(), String> {
    let entry = keyring_entry(profile_id)?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => {}
        Err(_) => return Err("No se pudo eliminar la credencial del sistema".into()),
    }
    if let Ok(mut guard) = key_cache().lock() {
        guard.remove(profile_id);
    }
    Ok(())
}

pub fn validate_profile_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        return Err("Identificador de proveedor STT invalido".into());
    }
    Ok(())
}

/// Only same-origin redirects are followed (same scheme, host and port), at
/// most `MAX_REDIRECTS` times. reqwest strips `Authorization` on cross-host
/// redirects but keeps custom auth headers (`xi-api-key`, `api-key`, extra
/// headers) and follows HTTPS -> HTTP downgrades, so any other redirect stops
/// and surfaces as an HTTP 3xx error instead of leaking credentials.
pub fn redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() > MAX_REDIRECTS {
            return attempt.error("demasiadas redirecciones");
        }
        let allowed = attempt
            .previous()
            .last()
            .is_some_and(|prev| same_origin_redirect(prev, attempt.url()));
        if allowed {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

pub fn same_origin_redirect(from: &reqwest::Url, to: &reqwest::Url) -> bool {
    from.scheme() == to.scheme()
        && from.host_str().map(str::to_ascii_lowercase) == to.host_str().map(str::to_ascii_lowercase)
        && from.port_or_known_default() == to.port_or_known_default()
}

/// Shared builder for every STT HTTP client (dictation, video, connection tests).
pub fn http_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().redirect(redirect_policy())
}

fn is_reserved_header(name: &str) -> bool {
    RESERVED_HEADERS.contains(&name.trim().to_ascii_lowercase().as_str())
}

fn looks_like_secret_header(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    SECRET_HEADER_HINTS.iter().any(|hint| lower.contains(hint))
}

/// Removes any occurrence of `secret` from text that may reach the UI or logs
/// (some proxies echo the received credential in their error body).
pub(crate) fn redact(text: &str, secret: Option<&str>) -> String {
    match secret.map(str::trim).filter(|s| s.len() >= 6) {
        Some(secret) => text.replace(secret, "***"),
        None => text.to_owned(),
    }
}

/// Profile ids removed between two settings snapshots, whose keyring entries
/// must be forgotten so a future profile reusing the id never inherits them.
pub fn removed_profile_ids(old: &[SttProfile], new: &[SttProfile]) -> Vec<String> {
    old.iter()
        .filter(|p| p.id != DEFAULT_GROQ_ID && !new.iter().any(|n| n.id == p.id))
        .map(|p| p.id.clone())
        .collect()
}

pub fn forget_removed_profile_keys(old: &[SttProfile], new: &[SttProfile]) {
    for id in removed_profile_ids(old, new) {
        let _ = delete_key(&id);
        crate::key_pool::remove_all_extra(&id);
    }
}

fn is_local_or_private_host(host: &str) -> bool {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    if h.eq_ignore_ascii_case("localhost") || h.ends_with(".local") {
        return true;
    }
    match h.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.is_loopback() || v4.is_private(),
        Ok(IpAddr::V6(v6)) => v6.is_loopback() || v6.is_unique_local(),
        Err(_) => false,
    }
}

pub fn validate_base_url(raw: &str) -> Result<reqwest::Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 500 {
        return Err("URL de endpoint STT invalida".into());
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| "La URL del endpoint STT no tiene un formato valido".to_owned())?;
    let host = parsed
        .host_str()
        .ok_or("La URL del endpoint STT debe incluir un host")?;
    match parsed.scheme() {
        "https" => {}
        "http" if is_local_or_private_host(host) => {}
        "http" => {
            return Err(
                "Los endpoints remotos deben usar HTTPS (HTTP solo esta permitido en red local o localhost)"
                    .into(),
            );
        }
        _ => return Err("La URL del endpoint STT debe empezar con https:// o http://".into()),
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("No incluyas credenciales en la URL; usa el campo de clave API".into());
    }
    // Query strings would end up before the appended `/audio/transcriptions`
    // path and are a common place to paste `?api_key=...` by mistake.
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("La URL del endpoint STT no puede incluir parametros (?...) ni fragmentos (#...)".into());
    }
    Ok(parsed)
}

impl SttProfile {
    pub fn validate(&self) -> Result<(), String> {
        validate_profile_id(&self.id)?;
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            return Err("Nombre de proveedor STT invalido".into());
        }
        if self.id == DEFAULT_GROQ_ID && self.kind != SttProviderKind::OpenaiCompat {
            return Err("El perfil de Groq solo puede usar https://api.groq.com con su clave".into());
        }
        if !(10..=300).contains(&self.timeout_secs) {
            return Err("El tiempo de espera STT debe estar entre 10 y 300 segundos".into());
        }
        if is_subscription_kind(&self.kind) {
            if !self.extra_headers.is_empty() {
                return Err(
                    "Los proveedores con suscripcion no usan cabeceras personalizadas".into(),
                );
            }
            return Ok(());
        }
        let url = validate_base_url(&self.base_url)?;
        // The Groq profile shares the legacy keyring entry; it can never point elsewhere.
        if self.id == DEFAULT_GROQ_ID
            && (url.scheme() != "https"
                || url.host_str() != Some("api.groq.com")
                || self.auth_mode != SttAuthMode::Bearer
                || self.kind != SttProviderKind::OpenaiCompat)
        {
            return Err("El perfil de Groq solo puede usar https://api.groq.com con su clave".into());
        }
        let model = self.model.trim();
        if model.is_empty() || model.len() > 160 || model.chars().any(char::is_control) {
            return Err("Modelo de proveedor STT invalido".into());
        }
        if self.auth_mode == SttAuthMode::Header {
            let h = self.auth_header.trim();
            if h.is_empty()
                || h.len() > 100
                || HeaderName::from_bytes(h.as_bytes()).is_err()
                || is_reserved_header(h)
            {
                return Err("Nombre de cabecera de autenticacion invalido".into());
            }
        }
        if self.extra_headers.len() > MAX_EXTRA_HEADERS {
            return Err("Demasiadas cabeceras personalizadas".into());
        }
        for (k, v) in &self.extra_headers {
            let name = k.trim();
            if name.is_empty()
                || name.len() > 100
                || v.len() > 1024
                || HeaderName::from_bytes(name.as_bytes()).is_err()
                || HeaderValue::from_str(v.trim()).is_err()
                || is_reserved_header(name)
            {
                return Err(format!("Cabecera personalizada invalida: {name}"));
            }
            if looks_like_secret_header(name)
                || (self.auth_mode == SttAuthMode::Header
                    && name.eq_ignore_ascii_case(self.auth_header.trim()))
            {
                return Err(format!(
                    "La cabecera {name} parece una credencial: usa el campo Clave API, que se guarda en el almacen seguro del sistema"
                ));
            }
        }
        if !["auto", "verbose_json", "json", "text"].contains(&self.response_format.as_str()) {
            return Err("Formato de respuesta STT no admitido".into());
        }
        Ok(())
    }

    pub fn requires_key(&self) -> bool {
        !is_subscription_kind(&self.kind) && self.auth_mode != SttAuthMode::None
    }
}

pub fn validate_profiles(profiles: &[SttProfile], active_id: &str) -> Result<(), String> {
    if profiles.len() > MAX_PROFILES {
        return Err("Demasiados perfiles STT configurados".into());
    }
    let mut seen = std::collections::HashSet::new();
    for p in profiles {
        p.validate()?;
        if !seen.insert(p.id.as_str()) {
            return Err(format!("Perfil STT duplicado: {}", p.id));
        }
    }
    if !active_id.is_empty() && active_id != DEFAULT_GROQ_ID && !seen.contains(active_id) {
        return Err("El perfil STT activo no existe".into());
    }
    Ok(())
}

/// Resolves the active remote STT profile from `Settings`, preserving full
/// backward compatibility with existing Groq-only settings.
pub fn active_profile(settings: &Settings) -> SttProfile {
    let target = if settings.active_stt_profile.trim().is_empty() {
        DEFAULT_GROQ_ID
    } else {
        settings.active_stt_profile.trim()
    };
    if let Some(found) = settings.stt_profiles.iter().find(|p| p.id == target) {
        return found.clone();
    }
    groq_preset(&settings.model)
}

pub fn active_profile_is_subscription(settings: &Settings) -> bool {
    is_subscription_kind(&active_profile(settings).kind)
}

pub fn active_profile_ready(settings: &Settings) -> bool {
    let profile = active_profile(settings);
    match profile.kind {
        SttProviderKind::Codex => crate::cli_stt::codex_ready(),
        SttProviderKind::Claude => crate::cli_stt::claude_ready(),
        _ => !profile.requires_key() || has_key(&profile.id),
    }
}

pub fn supports_word_timestamps(settings: &Settings) -> bool {
    let profile = active_profile(settings);
    match profile.kind {
        SttProviderKind::OpenaiCompat => effective_openai_response_format(&profile) == "verbose_json",
        SttProviderKind::Deepgram | SttProviderKind::Elevenlabs => true,
        SttProviderKind::Codex | SttProviderKind::Claude => false,
    }
}

pub fn active_profile_missing_key_error(settings: &Settings) -> String {
    let profile = active_profile(settings);
    match profile.kind {
        SttProviderKind::Codex => return crate::cli_stt::codex_problem(),
        SttProviderKind::Claude => return crate::cli_stt::claude_problem(),
        _ => {}
    }
    if profile.id == DEFAULT_GROQ_ID {
        "Configura o importa la clave Groq antes de grabar".into()
    } else {
        format!(
            "Configura la clave API de {} en Transcripcion antes de grabar",
            profile.name
        )
    }
}

pub fn profile_statuses(settings: &Settings) -> Vec<SttProfileStatus> {
    let mut ids: Vec<String> = Vec::new();
    ids.push(DEFAULT_GROQ_ID.to_owned());
    for p in &settings.stt_profiles {
        if !ids.iter().any(|existing| existing == &p.id) {
            ids.push(p.id.clone());
        }
    }
    let mut codex_ready: Option<bool> = None;
    let mut claude_ready: Option<bool> = None;
    ids.into_iter()
    .map(|id| {
        let kind = settings
            .stt_profiles
            .iter()
            .find(|profile| profile.id == id)
            .map(|profile| profile.kind.clone());
        let has_key = match kind {
            Some(SttProviderKind::Codex) => {
                *codex_ready.get_or_insert_with(crate::cli_stt::codex_ready)
            }
            Some(SttProviderKind::Claude) => {
                *claude_ready.get_or_insert_with(crate::cli_stt::claude_ready)
            }
            _ => has_key(&id),
        };
        SttProfileStatus { has_key, id }
    })
    .collect()
}

pub fn openai_transcriptions_url(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if base.ends_with("/audio/transcriptions") || base.ends_with("/transcriptions") {
        base.to_owned()
    } else {
        format!("{base}/audio/transcriptions")
    }
}

pub fn deepgram_listen_url(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if base.ends_with("/listen") {
        base.to_owned()
    } else {
        format!("{base}/listen")
    }
}

pub fn elevenlabs_stt_url(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if base.ends_with("/speech-to-text") {
        base.to_owned()
    } else {
        format!("{base}/speech-to-text")
    }
}

/// Models like OpenAI `gpt-4o-transcribe` and `gpt-4o-mini-transcribe` reject
/// `response_format=verbose_json` with HTTP 400 and only accept `json` or `text`.
pub fn effective_openai_response_format(profile: &SttProfile) -> &'static str {
    match profile.response_format.as_str() {
        "verbose_json" => "verbose_json",
        "json" => "json",
        "text" => "text",
        _ => {
            let model = profile.model.to_ascii_lowercase();
            if model.contains("gpt-4o") || model.contains("voxtral") {
                "json"
            } else {
                "verbose_json"
            }
        }
    }
}

fn build_headers(profile: &SttProfile, key: Option<&str>) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    if let Some(secret) = key {
        match profile.auth_mode {
            SttAuthMode::Bearer => {
                let value = HeaderValue::from_str(&format!("Bearer {secret}"))
                    .map_err(|_| "Clave API invalida para cabecera HTTP")?;
                headers.insert(reqwest::header::AUTHORIZATION, value);
            }
            SttAuthMode::Token => {
                let value = HeaderValue::from_str(&format!("Token {secret}"))
                    .map_err(|_| "Clave API invalida para cabecera HTTP")?;
                headers.insert(reqwest::header::AUTHORIZATION, value);
            }
            SttAuthMode::XiApiKey => {
                let value = HeaderValue::from_str(secret)
                    .map_err(|_| "Clave API invalida para cabecera HTTP")?;
                headers.insert(HeaderName::from_static("xi-api-key"), value);
            }
            SttAuthMode::Header => {
                let name = HeaderName::from_bytes(profile.auth_header.trim().as_bytes())
                    .map_err(|_| "Nombre de cabecera de autenticacion invalido")?;
                let value = HeaderValue::from_str(secret)
                    .map_err(|_| "Clave API invalida para cabecera HTTP")?;
                headers.insert(name, value);
            }
            SttAuthMode::None => {}
        }
    }
    for (k, v) in &profile.extra_headers {
        let name = HeaderName::from_bytes(k.trim().as_bytes())
            .map_err(|_| format!("Cabecera invalida: {k}"))?;
        let value =
            HeaderValue::from_str(v.trim()).map_err(|_| format!("Valor de cabecera invalido: {k}"))?;
        headers.insert(name, value);
    }
    Ok(headers)
}

pub(crate) fn resolve_auth_key(profile: &SttProfile) -> Result<Option<String>, String> {
    if !profile.requires_key() {
        return Ok(None);
    }
    Ok(Some(read_key(&profile.id)?))
}

fn content_type_for_extension(ext: &str) -> &'static str {
    match ext {
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "mp3" | "mpga" | "mpeg" => "audio/mpeg",
        "m4a" | "mp4" => "audio/mp4",
        "ogg" => "audio/ogg",
        "webm" => "audio/webm",
        _ => "application/octet-stream",
    }
}

/// Normalizes an OpenAI-compatible response (`verbose_json`, `json`, or plain `text`)
/// into `{ "text": String, "words": [...], "segments": [...] }`.
pub fn parse_openai_response(body: &str, response_format: &str) -> Result<Value, String> {
    if response_format == "text" {
        return Ok(json!({ "text": body.trim(), "words": [], "segments": [] }));
    }
    let parsed: Value = serde_json::from_str(body)
        .map_err(|_| "El proveedor devolvio una respuesta que no se pudo leer".to_owned())?;
    let text = parsed
        .get("text")
        .and_then(Value::as_str)
        .ok_or("El proveedor no devolvio texto")?;
    if parsed.get("segments").is_some() || parsed.get("words").is_some() {
        Ok(parsed)
    } else {
        Ok(json!({ "text": text, "words": [], "segments": [] }))
    }
}

/// Normalizes a Deepgram `/v1/listen` response into Whispera's standard JSON shape.
pub fn parse_deepgram_response(body: &str) -> Result<Value, String> {
    let parsed: Value = serde_json::from_str(body)
        .map_err(|_| "Deepgram devolvio una respuesta invalida".to_owned())?;
    let alt = parsed
        .pointer("/results/channels/0/alternatives/0")
        .ok_or("Deepgram no devolvio transcripcion")?;
    let text = alt
        .get("transcript")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let words: Vec<Value> = alt
        .get("words")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|w| {
                    let word = w
                        .get("punctuated_word")
                        .or_else(|| w.get("word"))
                        .and_then(Value::as_str)?;
                    let start = w.get("start").and_then(Value::as_f64).unwrap_or(0.0);
                    let end = w.get("end").and_then(Value::as_f64).unwrap_or(start);
                    Some(json!({ "word": word, "start": start, "end": end }))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({ "text": text, "words": words, "segments": [] }))
}

/// Normalizes an ElevenLabs `/v1/speech-to-text` response into Whispera's standard JSON shape.
pub fn parse_elevenlabs_response(body: &str) -> Result<Value, String> {
    let parsed: Value = serde_json::from_str(body)
        .map_err(|_| "ElevenLabs devolvio una respuesta invalida".to_owned())?;
    let text = parsed
        .get("text")
        .and_then(Value::as_str)
        .ok_or("ElevenLabs no devolvio texto")?;
    let words: Vec<Value> = parsed
        .get("words")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|w| {
                    if w.get("type").and_then(Value::as_str) == Some("spacing") {
                        return None;
                    }
                    let word = w.get("text").and_then(Value::as_str)?;
                    let start = w.get("start").and_then(Value::as_f64).unwrap_or(0.0);
                    let end = w.get("end").and_then(Value::as_f64).unwrap_or(start);
                    Some(json!({ "word": word, "start": start, "end": end }))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({ "text": text, "words": words, "segments": [] }))
}

// A bare status code does not tell the user whether to fix the key, the URL or wait.
pub(crate) fn http_reason(provider_name: &str, status: u16, body: &str) -> String {
    match status {
        300..=399 => format!(
            "{provider_name} respondió con una redirección (HTTP {status}) y por seguridad no se sigue. Revisá la URL base"
        ),
        401 | 403 => format!(
            "la clave de {provider_name} es inválida, fue revocada o no tiene permisos (HTTP {status}). Revisala en Configuración"
        ),
        413 => format!("el audio supera el tamaño que acepta {provider_name}"),
        429 => format!("se alcanzó el límite de uso de {provider_name}. Esperá unos minutos"),
        500..=599 => format!(
            "{provider_name} no está disponible ahora (HTTP {status}). Probá de nuevo en unos minutos"
        ),
        _ => {
            let detail = serde_json::from_str::<Value>(body).ok().and_then(|v| {
                v.pointer("/error/message")
                    .or_else(|| v.get("detail"))
                    .or_else(|| v.get("err_msg"))
                    .and_then(Value::as_str)
                    .map(|s| s.chars().filter(|c| !c.is_control()).take(180).collect::<String>())
            });
            match detail {
                Some(msg) if !msg.trim().is_empty() => {
                    format!("{provider_name} respondió HTTP {status}: {}", msg.trim())
                }
                _ => format!("{provider_name} respondió HTTP {status}"),
            }
        }
    }
}

/// Puts the key that got a 429 (or was rejected) to rest, so the next request
/// rotates to another key of the same profile (`key_pool`).
fn note_key_failure(secret: Option<&str>, status: u16, headers: &reqwest::header::HeaderMap, body: &str) {
    let (Some(key), Some(reason)) = (secret, crate::key_pool::should_rotate(status)) else {
        return;
    };
    let hint = crate::key_pool::rest_hint(headers, body);
    crate::key_pool::rest(key, crate::key_pool::rest_for(reason, hint), reason);
}

pub(crate) fn friendly_http_error(provider_name: &str, status: u16, body: &str, secret: Option<&str>) -> String {
    redact(
        &format!(
            "No se pudo transcribir: {}. El audio original sigue disponible para reintentar.",
            http_reason(provider_name, status, body)
        ),
        secret,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn transcribe_with_key(
    http: &reqwest::Client,
    profile: &SttProfile,
    key: Option<String>,
    bytes: Vec<u8>,
    extension: &str,
    language: &str,
    rules: &[Rule],
    granularity: Option<&str>,
) -> Result<Value, String> {
    let headers = build_headers(profile, key.as_deref())?;
    let timeout = Duration::from_secs(profile.timeout_secs);
    let secret = key.as_deref();
    match profile.kind {
        SttProviderKind::OpenaiCompat => {
            send_openai_compat(
                http,
                profile,
                headers,
                timeout,
                bytes,
                extension,
                language,
                rules,
                granularity,
                secret,
            )
            .await
        }
        SttProviderKind::Deepgram => {
            send_deepgram(http, profile, headers, timeout, bytes, extension, language, rules, secret)
                .await
        }
        SttProviderKind::Elevenlabs => {
            send_elevenlabs(http, profile, headers, timeout, bytes, extension, language, secret)
                .await
        }
        SttProviderKind::Codex => {
            crate::cli_stt::transcribe_codex(http, profile, bytes, extension, language, rules)
                .await
        }
        SttProviderKind::Claude => {
            crate::cli_stt::transcribe_claude(profile, bytes, extension, language, rules).await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_openai_compat(
    http: &reqwest::Client,
    profile: &SttProfile,
    headers: HeaderMap,
    timeout: Duration,
    bytes: Vec<u8>,
    extension: &str,
    language: &str,
    rules: &[Rule],
    granularity: Option<&str>,
    secret: Option<&str>,
) -> Result<Value, String> {
    let url = openai_transcriptions_url(&profile.base_url);
    let mut format = effective_openai_response_format(profile);
    let can_fallback_json = profile.response_format == "auto" && format == "verbose_json";

    for attempt in 0..2 {
        let include_granularity = format == "verbose_json";
        let build_form = |payload: Vec<u8>| {
            let file = multipart::Part::bytes(payload).file_name(format!("audio.{extension}"));
            let mut form = multipart::Form::new()
                .part("file", file)
                .text("model", profile.model.clone())
                .text("response_format", format.to_owned())
                .text("temperature", "0");
            if include_granularity {
                if let Some(value) = granularity {
                    form = form.text("timestamp_granularities[]", value.to_owned());
                    if value != "segment" {
                        form = form.text("timestamp_granularities[]", "segment");
                    }
                }
            }
            if !rules.is_empty() {
                form = form.text("prompt", crate::groq::prompt(rules));
            }
            if language != "auto" && !language.is_empty() {
                form = form.text("language", language.to_owned());
            }
            form
        };

        let response = match http
            .post(&url)
            .headers(headers.clone())
            .timeout(timeout)
            .multipart(build_form(bytes.clone()))
            .send()
            .await
        {
            Ok(resp) => resp,
            Err(err) if !err.is_timeout() => http
                .post(&url)
                .headers(headers.clone())
                .timeout(timeout)
                .multipart(build_form(bytes.clone()))
                .send()
                .await
                .map_err(|_| {
                    format!(
                        "No se pudo conectar con {}. El audio original sigue disponible.",
                        profile.name
                    )
                })?,
            Err(_) => {
                return Err(format!(
                    "Tiempo de espera agotado al conectar con {}. El audio original sigue disponible.",
                    profile.name
                ))
            }
        };

        let status = response.status();
        let response_headers = response.headers().clone();
        let body = response
            .text()
            .await
            .map_err(|_| format!("No se pudo leer la respuesta de {}", profile.name))?;

        if status.is_success() {
            return parse_openai_response(&body, format);
        }

        // Some OpenAI-compatible servers and GPT-4o transcription models reject `verbose_json`.
        if attempt == 0
            && can_fallback_json
            && matches!(status.as_u16(), 400 | 422)
            && body.to_ascii_lowercase().contains("verbose_json")
        {
            format = "json";
            continue;
        }
        note_key_failure(secret, status.as_u16(), &response_headers, &body);
        return Err(friendly_http_error(&profile.name, status.as_u16(), &body, secret));
    }

    Err(format!("No se pudo completar la transcripcion con {}", profile.name))
}

/// `/listen` URL with model, formatting, language and (Nova-3 only) keyterms.
pub fn deepgram_request_url(
    profile: &SttProfile,
    language: &str,
    rules: &[Rule],
) -> Result<reqwest::Url, String> {
    let mut url = reqwest::Url::parse(&deepgram_listen_url(&profile.base_url))
        .map_err(|_| "URL de Deepgram invalida")?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("model", &profile.model);
        pairs.append_pair("smart_format", "true");
        pairs.append_pair("punctuate", "true");
        if language == "auto" || language.is_empty() {
            pairs.append_pair("detect_language", "true");
        } else {
            pairs.append_pair("language", language);
        }
        // Keyterm prompting only exists on Nova-3; older models reject the parameter.
        let keyterms = profile.model.trim().to_ascii_lowercase().starts_with("nova-3");
        let mut count = 0usize;
        for r in rules.iter().filter(|r| keyterms && r.enabled) {
            let term = r.target.trim();
            if !term.is_empty() && term.len() <= 60 {
                pairs.append_pair("keyterm", term);
                count += 1;
                if count >= 20 {
                    break;
                }
            }
        }
    }
    Ok(url)
}

#[allow(clippy::too_many_arguments)]
async fn send_deepgram(
    http: &reqwest::Client,
    profile: &SttProfile,
    headers: HeaderMap,
    timeout: Duration,
    bytes: Vec<u8>,
    extension: &str,
    language: &str,
    rules: &[Rule],
    secret: Option<&str>,
) -> Result<Value, String> {
    let url = deepgram_request_url(profile, language, rules)?;
    let response = http
        .post(url)
        .headers(headers)
        .header(reqwest::header::CONTENT_TYPE, content_type_for_extension(extension))
        .timeout(timeout)
        .body(bytes)
        .send()
        .await
        .map_err(|_| {
            format!(
                "No se pudo conectar con {}. El audio original sigue disponible.",
                profile.name
            )
        })?;
    let status = response.status();
    let response_headers = response.headers().clone();
    let body = response
        .text()
        .await
        .map_err(|_| format!("No se pudo leer la respuesta de {}", profile.name))?;
    if !status.is_success() {
        note_key_failure(secret, status.as_u16(), &response_headers, &body);
        return Err(friendly_http_error(&profile.name, status.as_u16(), &body, secret));
    }
    parse_deepgram_response(&body)
}

#[allow(clippy::too_many_arguments)]
async fn send_elevenlabs(
    http: &reqwest::Client,
    profile: &SttProfile,
    headers: HeaderMap,
    timeout: Duration,
    bytes: Vec<u8>,
    extension: &str,
    language: &str,
    secret: Option<&str>,
) -> Result<Value, String> {
    let url = elevenlabs_stt_url(&profile.base_url);
    let file = multipart::Part::bytes(bytes).file_name(format!("audio.{extension}"));
    let mut form = multipart::Form::new()
        .part("file", file)
        .text("model_id", profile.model.clone())
        .text("tag_audio_events", "false");
    if language != "auto" && !language.is_empty() {
        form = form.text("language_code", language.to_owned());
    }
    let response = http
        .post(&url)
        .headers(headers)
        .timeout(timeout)
        .multipart(form)
        .send()
        .await
        .map_err(|_| {
            format!(
                "No se pudo conectar con {}. El audio original sigue disponible.",
                profile.name
            )
        })?;
    let status = response.status();
    let response_headers = response.headers().clone();
    let body = response
        .text()
        .await
        .map_err(|_| format!("No se pudo leer la respuesta de {}", profile.name))?;
    if !status.is_success() {
        note_key_failure(secret, status.as_u16(), &response_headers, &body);
        return Err(friendly_http_error(&profile.name, status.as_u16(), &body, secret));
    }
    parse_elevenlabs_response(&body)
}

/// Tests connectivity and authentication for a configured (or unsaved draft) STT profile.
/// If `key_override` is provided, tests that key without persisting it.
pub async fn test_profile(
    profile: &SttProfile,
    key_override: Option<String>,
) -> Result<SttTestResult, String> {
    profile.validate()?;
    if profile.kind == SttProviderKind::Codex {
        return crate::cli_stt::test_codex().await;
    }
    if profile.kind == SttProviderKind::Claude {
        return crate::cli_stt::test_claude().await;
    }
    let key = match key_override.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()) {
        Some(k) => Some(k),
        None => resolve_auth_key(profile)?,
    };
    let headers = build_headers(profile, key.as_deref())?;
    let http = http_client_builder()
        .timeout(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(8))
        .build()
        .map_err(|_| "No se pudo iniciar la conexion de prueba")?;
    let probe_url = probe_url(profile);
    let started = Instant::now();
    let response = http
        .get(&probe_url)
        .headers(headers)
        .send()
        .await
        .map_err(|_| format!("No se pudo conectar con {}", profile.name))?;
    let latency_ms = started.elapsed().as_millis() as u64;
    let code = response.status().as_u16();
    if response.status().is_success() {
        return Ok(SttTestResult {
            ok: true,
            status: code,
            latency_ms,
            message: format!("Conectado con {} ({latency_ms} ms)", profile.name),
        });
    }
    // Custom local servers (e.g. whisper.cpp server) often have no `/models` route and reply 404/405.
    if profile.kind == SttProviderKind::OpenaiCompat
        && !profile.requires_key()
        && matches!(code, 404 | 405)
    {
        return Ok(SttTestResult {
            ok: true,
            status: code,
            latency_ms,
            message: format!("Servidor accesible ({latency_ms} ms; sin listado /models)"),
        });
    }
    let body = response.text().await.unwrap_or_default();
    Ok(SttTestResult {
        ok: false,
        status: code,
        latency_ms,
        message: redact(&http_reason(&profile.name, code, &body), key.as_deref()),
    })
}

/// Lightweight authenticated GET used by "Probar conexion" for each protocol.
pub fn probe_url(profile: &SttProfile) -> String {
    let base = profile.base_url.trim().trim_end_matches('/');
    match profile.kind {
        SttProviderKind::OpenaiCompat => {
            let root = base
                .strip_suffix("/audio/transcriptions")
                .or_else(|| base.strip_suffix("/transcriptions"))
                .unwrap_or(base);
            format!("{root}/models")
        }
        SttProviderKind::Deepgram => {
            format!("{}/projects", base.strip_suffix("/listen").unwrap_or(base))
        }
        SttProviderKind::Elevenlabs => {
            format!("{}/models", base.strip_suffix("/speech-to-text").unwrap_or(base))
        }
        SttProviderKind::Codex | SttProviderKind::Claude => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_urls_requiring_https_for_remote_and_allowing_local_http() {
        assert!(validate_base_url("https://api.openai.com/v1").is_ok());
        assert!(validate_base_url("http://127.0.0.1:8000/v1").is_ok());
        assert!(validate_base_url("http://localhost:8080/v1").is_ok());
        assert!(validate_base_url("http://192.168.1.50:8000/v1").is_ok());
        assert!(validate_base_url("http://169.254.169.254/latest").is_err());
        assert!(validate_base_url("http://api.openai.com/v1").is_err());
        assert!(validate_base_url("https://user:pass@api.openai.com/v1").is_err());
        assert!(validate_base_url("ftp://example.com").is_err());
    }

    #[test]
    fn gpt4o_transcribe_uses_json_automatically_while_whisper_uses_verbose_json() {
        let mut p = groq_preset("whisper-large-v3-turbo");
        assert_eq!(effective_openai_response_format(&p), "verbose_json");
        p.model = "gpt-4o-transcribe".into();
        assert_eq!(effective_openai_response_format(&p), "json");
        p.model = "gpt-4o-mini-transcribe".into();
        assert_eq!(effective_openai_response_format(&p), "json");
        p.response_format = "text".into();
        assert_eq!(effective_openai_response_format(&p), "text");
    }

    #[test]
    fn builds_endpoint_urls_without_duplicating_suffixes() {
        assert_eq!(
            openai_transcriptions_url("https://api.openai.com/v1/"),
            "https://api.openai.com/v1/audio/transcriptions"
        );
        assert_eq!(
            openai_transcriptions_url("http://127.0.0.1:8000/v1/audio/transcriptions"),
            "http://127.0.0.1:8000/v1/audio/transcriptions"
        );
        assert_eq!(
            deepgram_listen_url("https://api.deepgram.com/v1"),
            "https://api.deepgram.com/v1/listen"
        );
        assert_eq!(
            elevenlabs_stt_url("https://api.elevenlabs.io/v1/"),
            "https://api.elevenlabs.io/v1/speech-to-text"
        );
    }

    #[test]
    fn parses_openai_deepgram_and_elevenlabs_responses_uniformly() {
        let openai_simple = parse_openai_response(r#"{"text":"Hola mundo"}"#, "json").unwrap();
        assert_eq!(openai_simple["text"], "Hola mundo");
        assert!(openai_simple["words"].is_array());

        let openai_text = parse_openai_response("  Hola texto plano \n", "text").unwrap();
        assert_eq!(openai_text["text"], "Hola texto plano");

        let dg = parse_deepgram_response(
            r#"{"results":{"channels":[{"alternatives":[{"transcript":"Buenos dias","words":[{"word":"buenos","punctuated_word":"Buenos","start":0.1,"end":0.4}]}]}]}}"#,
        )
        .unwrap();
        assert_eq!(dg["text"], "Buenos dias");
        assert_eq!(dg["words"][0]["word"], "Buenos");

        let el = parse_elevenlabs_response(
            r#"{"text":"Prueba ok","words":[{"text":"Prueba","start":0.0,"end":0.3,"type":"word"},{"text":" ","start":0.3,"end":0.35,"type":"spacing"}]}"#,
        )
        .unwrap();
        assert_eq!(el["text"], "Prueba ok");
        assert_eq!(el["words"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn active_profile_falls_back_to_groq_with_settings_model() {
        let mut settings = Settings::default();
        settings.model = "whisper-large-v3".into();
        let active = active_profile(&settings);
        assert_eq!(active.id, "groq");
        assert_eq!(active.model, "whisper-large-v3");
    }

    fn rule(target: &str) -> Rule {
        Rule { id: target.into(), source: target.to_lowercase(), target: target.into(), enabled: true }
    }

    fn custom(id: &str) -> SttProfile {
        let mut p = groq_preset("whisper-1");
        p.id = id.into();
        p.name = "Endpoint".into();
        p.base_url = "https://api.example.com/v1".into();
        p
    }

    #[test]
    fn redirects_are_followed_only_within_the_same_origin() {
        let url = |s: &str| reqwest::Url::parse(s).unwrap();
        assert!(same_origin_redirect(&url("https://api.x.com/v1/a"), &url("https://API.x.com/v2/b")));
        assert!(same_origin_redirect(&url("https://api.x.com/a"), &url("https://api.x.com:443/b")));
        assert!(!same_origin_redirect(&url("https://api.x.com/a"), &url("http://api.x.com/a")));
        assert!(!same_origin_redirect(&url("https://api.x.com/a"), &url("https://evil.com/a")));
        assert!(!same_origin_redirect(&url("http://127.0.0.1:8000/a"), &url("http://127.0.0.1:9000/a")));
    }

    #[test]
    fn credentials_never_live_in_extra_headers_or_urls() {
        let mut p = custom("custom");
        p.extra_headers.insert("X-Request-Source".into(), "whispera".into());
        assert!(p.validate().is_ok());
        for name in ["Authorization", "x-api-key", "api-key", "X-Auth-Token", "Cookie", "Ocp-Apim-Subscription-Key"] {
            let mut bad = custom("custom");
            bad.extra_headers.insert(name.into(), "secret-value".into());
            assert!(bad.validate().is_err(), "{name} must be rejected");
        }
        for name in ["Host", "Content-Length", "Transfer-Encoding"] {
            let mut bad = custom("custom");
            bad.extra_headers.insert(name.into(), "x".into());
            assert!(bad.validate().is_err(), "{name} must be rejected");
        }
        let mut header_mode = custom("azure");
        header_mode.auth_mode = SttAuthMode::Header;
        header_mode.auth_header = "api-key".into();
        assert!(header_mode.validate().is_ok());
        header_mode.auth_header = "Host".into();
        assert!(header_mode.validate().is_err());
        assert!(validate_base_url("https://api.example.com/v1?api_key=abc").is_err());
        assert!(validate_base_url("https://api.example.com/v1#frag").is_err());
    }

    #[test]
    fn groq_profile_cannot_point_its_shared_key_elsewhere() {
        let mut groq = groq_preset("whisper-large-v3-turbo");
        assert!(groq.validate().is_ok());
        groq.base_url = "https://proxy.example.com/openai/v1".into();
        assert!(groq.validate().is_err());
        let mut groq = groq_preset("whisper-large-v3-turbo");
        groq.auth_mode = SttAuthMode::Header;
        groq.auth_header = "x-groq".into();
        assert!(groq.validate().is_err());
        // Any other id may use any HTTPS host.
        assert!(custom("proxy").validate().is_ok());
    }

    #[test]
    fn errors_redact_echoed_secrets_and_explain_redirects() {
        let body = r#"{"error":{"message":"Invalid header value sk-live-1234567890 received"}}"#;
        let message = friendly_http_error("Proxy", 400, body, Some("sk-live-1234567890"));
        assert!(!message.contains("sk-live-1234567890"));
        assert!(message.contains("***"));
        assert!(friendly_http_error("Proxy", 302, "", None).contains("redirección"));
        assert!(friendly_http_error("Groq", 401, "", None).contains("clave"));
        assert!(friendly_http_error("Groq", 503, "", None).contains("503"));
        for status in [401, 413, 429, 503, 418] {
            assert!(friendly_http_error("Groq", status, "", None).contains("reintentar"));
        }
    }

    #[test]
    fn removed_profiles_are_the_only_keys_forgotten() {
        let old = vec![groq_preset("whisper-large-v3"), custom("openai"), custom("custom")];
        let new = vec![custom("openai")];
        assert_eq!(removed_profile_ids(&old, &new), vec!["custom".to_owned()]);
        assert!(removed_profile_ids(&new, &new).is_empty());
    }

    #[test]
    fn probe_and_deepgram_urls_follow_each_protocol() {
        let mut p = custom("local");
        p.base_url = "http://127.0.0.1:8000/v1/audio/transcriptions".into();
        assert_eq!(probe_url(&p), "http://127.0.0.1:8000/v1/models");
        p.base_url = "http://127.0.0.1:8000/v1/transcriptions".into();
        assert_eq!(probe_url(&p), "http://127.0.0.1:8000/v1/models");
        p.kind = SttProviderKind::Deepgram;
        p.base_url = "https://api.deepgram.com/v1/listen".into();
        assert_eq!(probe_url(&p), "https://api.deepgram.com/v1/projects");

        let rules = vec![rule("Whispera")];
        p.model = "nova-3".into();
        let nova3 = deepgram_request_url(&p, "es", &rules).unwrap();
        assert!(nova3.as_str().contains("keyterm=Whispera") && nova3.as_str().contains("language=es"));
        p.model = "nova-2".into();
        let nova2 = deepgram_request_url(&p, "auto", &rules).unwrap();
        assert!(!nova2.as_str().contains("keyterm") && nova2.as_str().contains("detect_language=true"));
    }

    #[test]
    fn cross_origin_redirect_never_receives_the_custom_auth_header() {
        use std::io::{BufRead, BufReader, Read, Write};
        let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let target_addr = target.local_addr().unwrap();
        let origin = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin_addr = origin.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = origin.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut input = BufReader::new(stream.try_clone().unwrap());
            let mut headers = String::new();
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                if input.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
                headers.push_str(&line);
            }
            let mut body = vec![0; length];
            input.read_exact(&mut body).unwrap();
            write!(
                stream,
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{target_addr}/v1/audio/transcriptions\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            headers
        });
        let mut profile = custom("eleven-proxy");
        profile.base_url = format!("http://{origin_addr}/v1");
        profile.auth_mode = SttAuthMode::XiApiKey;
        let http = http_client_builder().build().unwrap();
        let result = tauri::async_runtime::block_on(transcribe_with_key(
            &http,
            &profile,
            Some("synthetic-secret-123".into()),
            b"audio".to_vec(),
            "wav",
            "es",
            &[],
            None,
        ));
        let headers = server.join().unwrap();
        assert!(headers.to_ascii_lowercase().contains("xi-api-key: synthetic-secret-123"));
        let message = result.unwrap_err();
        assert!(message.contains("redirección"), "{message}");
        assert!(!message.contains("synthetic-secret-123"));
        std::thread::sleep(Duration::from_millis(300));
        assert!(target.accept().is_err(), "the redirect target must never be contacted");
    }
}
