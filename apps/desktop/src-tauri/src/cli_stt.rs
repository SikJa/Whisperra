//! Speech-to-text with the user's ChatGPT (Codex) and Claude subscriptions.
//!
//! Both adapters reuse the sign-in the CLIs already keep on this computer and
//! read it on every request; tokens are never copied to settings, SQLite, the
//! keyring or logs:
//! - Codex: `~/.codex/auth.json` (or `CODEX_HOME/auth.json`). Only ChatGPT
//!   subscription logins are accepted; OpenAI API keys are never used. The
//!   audio is posted to `chatgpt.com/backend-api/transcribe`.
//! - Claude: `~/.claude/.credentials.json` (macOS Keychain), opening the
//!   Anthropic dictation WebSocket with the same token Claude Code's `/voice` uses.
//!   The server decides access: sessions without the `user:voice` scope are accepted
//!   too (verified against Claude Code 2.1.353), so the scope is never checked locally.
//!
//! Expired sessions are never refreshed here: the user is told to renew them
//! with the CLI, so Whispera never rewrites another app's credentials.

use crate::stt_providers::{SttProfile, SttTestResult};
use crate::storage::Rule;
use base64::Engine as _;
use futures_util::{FutureExt, SinkExt, StreamExt};
use reqwest::multipart;
use serde_json::{json, Value};
use std::io::{ErrorKind, Read, Write};
use tokio::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

const CODEX_TRANSCRIBE_URL: &str = "https://chatgpt.com/backend-api/transcribe";
const CODEX_MODEL: &str = "gpt-transcribe";
const CODEX_ORIGINATOR: &str = "whispera";
const CHATGPT_AUTH_CLAIM: &str = "https://api.openai.com/auth";
const CODEX_TOKEN_MARGIN_SECS: i64 = 30;

const CLAUDE_HOST: &str = "wss://api.anthropic.com";
const CLAUDE_LISTEN_PATH: &str = "/api/ws/speech_to_text/voice_stream";
const CLAUDE_BETA: &str = "oauth-2025-04-20";
const CLAUDE_SAMPLE_RATE: u32 = 16_000;
/// 100 ms of 16-bit mono PCM at 16 kHz, the frame size Anthropic's dictation uses.
const CLAUDE_FRAME_BYTES: usize = 3_200;
const CLAUDE_TOKEN_MARGIN_MS: i64 = 60_000;
const CLAUDE_CLOSE_STREAM: &str = r#"{"type":"CloseStream"}"#;
const CLAUDE_MAX_KEYTERMS: usize = 50;
const CLAUDE_MAX_KEYTERM_CHARS: usize = 50;
const CLAUDE_QUIET_BEFORE_ENDPOINT: Duration = Duration::from_millis(1_500);
const CLAUDE_QUIET_AFTER_ENDPOINT: Duration = Duration::from_millis(500);
const CLAUDE_SAFETY_WINDOW: Duration = Duration::from_secs(5);
const CLAUDE_CONNECTION_CUT: &str = "Se cortó la conexión con el servicio de voz de Claude.";

const MAX_CREDENTIAL_FILE_BYTES: u64 = 1024 * 1024;
const CLAUDE_CREDENTIALS_TTL: Duration = Duration::from_secs(2);
const MAX_SUBSCRIPTION_PCM_BYTES: usize = 20 * 60 * 16_000 * 2;
const MAX_CODEX_WAV_BYTES: usize = 24_000_000;
const FFMPEG_CONVERT_TIMEOUT: Duration = Duration::from_secs(120);

pub(crate) fn warm_origin(kind: &crate::stt_providers::SttProviderKind) -> Option<&'static str> {
    use crate::stt_providers::SttProviderKind;
    match kind {
        SttProviderKind::Codex => Some("https://chatgpt.com/"),
        SttProviderKind::Claude => Some("https://api.anthropic.com/"),
        _ => None,
    }
}

const CODEX_MISSING: &str =
    "No hay una sesión de Codex iniciada. Abrí una terminal, ejecutá `codex login` y volvé a intentar.";
const CLAUDE_MISSING: &str =
    "No hay una sesión de Claude Code iniciada. Abrí una terminal, ejecutá `claude` para iniciar sesión y volvé a intentar.";

pub fn codex_problem() -> String {
    load_codex_session().err().unwrap_or_else(|| CODEX_MISSING.to_owned())
}

pub fn claude_problem() -> String {
    load_claude_session().err().unwrap_or_else(|| CLAUDE_MISSING.to_owned())
}

pub fn codex_ready() -> bool {
    load_codex_session().is_ok()
}

pub fn claude_ready() -> bool {
    load_claude_session().is_ok()
}

#[derive(Debug, PartialEq)]
struct CodexSession {
    access_token: String,
    account_id: String,
}

fn parse_json_object(text: &str) -> Option<Value> {
    serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}'))
        .ok()
        .filter(Value::is_object)
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                let drive = std::env::var_os("HOMEDRIVE")?;
                let path = std::env::var_os("HOMEPATH")?;
                let mut joined = std::ffi::OsString::from(drive);
                joined.push(path);
                (!joined.is_empty()).then(|| PathBuf::from(joined))
            })
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

fn codex_auth_path() -> Option<PathBuf> {
    let dir = std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(".codex")))?;
    Some(dir.join("auth.json"))
}

fn claude_credentials_path() -> Option<PathBuf> {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(".claude")))?;
    Some(dir.join(".credentials.json"))
}

fn jwt_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    serde_json::from_slice::<Value>(&bytes).ok()
}

fn parse_codex_auth(text: &str) -> Result<CodexSession, String> {
    let auth = parse_json_object(text)
        .ok_or_else(|| "El inicio de sesión de Codex no se pudo leer. Ejecutá `codex login`.".to_owned())?;
    let mode = auth.get("auth_mode").and_then(Value::as_str).unwrap_or("");
    let tokens = auth.get("tokens").filter(|value| value.is_object());
    let access_token = tokens
        .and_then(|tokens| tokens.get("access_token"))
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty());
    let has_api_key = auth
        .get("OPENAI_API_KEY")
        .and_then(Value::as_str)
        .is_some_and(|key| !key.trim().is_empty());
    if matches!(mode, "apikey" | "apiKey") || (access_token.is_none() && mode.is_empty() && has_api_key) {
        return Err(
            "Codex está configurado con una clave API de OpenAI. Whispera solo usa tu suscripción de ChatGPT: ejecutá `codex login` y elegí iniciar sesión con tu cuenta de ChatGPT."
                .to_owned(),
        );
    }
    let access_token = access_token.ok_or_else(|| {
        "La sesión de Codex no tiene un token válido. Ejecutá `codex login` para renovarla.".to_owned()
    })?;
    let claims = jwt_claims(access_token);
    let account_id = tokens
        .and_then(|tokens| tokens.get("account_id"))
        .and_then(Value::as_str)
        .filter(|account| !account.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            claims
                .as_ref()?
                .get(CHATGPT_AUTH_CLAIM)?
                .get("chatgpt_account_id")?
                .as_str()
                .filter(|account| !account.is_empty())
                .map(str::to_owned)
        })
        .ok_or_else(|| {
            "La sesión de Codex no tiene una cuenta de ChatGPT válida. Ejecutá `codex login`.".to_owned()
        })?;
    if claims
        .as_ref()
        .and_then(|claims| claims.get("exp"))
        .and_then(Value::as_i64)
        .is_some_and(|exp| exp <= now_unix_secs() + CODEX_TOKEN_MARGIN_SECS)
    {
        return Err(
            "La sesión de Codex venció. Abrí una terminal, ejecutá `codex login` y volvé a intentar."
                .to_owned(),
        );
    }
    Ok(CodexSession {
        access_token: access_token.to_owned(),
        account_id,
    })
}

fn read_text_capped(path: &Path, missing: &str, unreadable: &str) -> Result<String, String> {
    let metadata = std::fs::metadata(path).map_err(|error| match error.kind() {
        ErrorKind::NotFound => missing.to_owned(),
        _ => unreadable.to_owned(),
    })?;
    if !metadata.is_file() || metadata.len() > MAX_CREDENTIAL_FILE_BYTES {
        return Err(unreadable.to_owned());
    }
    let file = std::fs::File::open(path).map_err(|_| unreadable.to_owned())?;
    let mut text = String::new();
    file.take(MAX_CREDENTIAL_FILE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|_| unreadable.to_owned())?;
    if text.len() as u64 > MAX_CREDENTIAL_FILE_BYTES {
        return Err(unreadable.to_owned());
    }
    Ok(text)
}

fn load_codex_session() -> Result<CodexSession, String> {
    let path = codex_auth_path().ok_or_else(|| CODEX_MISSING.to_owned())?;
    let text = read_text_capped(
        &path,
        CODEX_MISSING,
        "No se pudo leer la sesión de Codex.",
    )?;
    parse_codex_auth(&text)
}

#[derive(Debug)]
struct ClaudeSession {
    access_token: String,
    organization: Option<String>,
}

fn parse_claude_credentials(creds: &Value) -> Result<ClaudeSession, String> {
    let oauth = creds
        .get("claudeAiOauth")
        .filter(|value| value.is_object())
        .ok_or_else(|| CLAUDE_MISSING.to_owned())?;
    let access_token = oauth
        .get("accessToken")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| {
            "La sesión de Claude Code no tiene un token válido. Ejecutá `claude` para renovarla."
                .to_owned()
        })?;
    if oauth
        .get("expiresAt")
        .and_then(Value::as_i64)
        .is_some_and(|expires_at| expires_at > 0 && expires_at <= now_ms() + CLAUDE_TOKEN_MARGIN_MS)
    {
        return Err(
            "La sesión de Claude Code venció. Abrí una terminal, ejecutá `claude` para renovarla y volvé a intentar."
                .to_owned(),
        );
    }
    let organization = oauth
        .get("organizationUuid")
        .and_then(Value::as_str)
        .filter(|org| !org.is_empty())
        .map(str::to_owned);
    Ok(ClaudeSession {
        access_token: access_token.to_owned(),
        organization,
    })
}

fn read_claude_credentials_value() -> Result<Value, String> {
    static CACHE: OnceLock<Mutex<Option<(Instant, Value)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((at, value)) = guard.as_ref() {
            if at.elapsed() < CLAUDE_CREDENTIALS_TTL {
                return Ok(value.clone());
            }
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(value) = read_claude_keychain() {
        if let Ok(mut guard) = cache.lock() {
            *guard = Some((Instant::now(), value.clone()));
        }
        return Ok(value);
    }
    let path = claude_credentials_path().ok_or_else(|| CLAUDE_MISSING.to_owned())?;
    let text = read_text_capped(
        &path,
        CLAUDE_MISSING,
        "No se pudo leer la sesión de Claude Code.",
    )?;
    let value = parse_json_object(&text).ok_or_else(|| {
        "El archivo de sesión de Claude Code no tiene un formato válido. Ejecutá `claude` para renovarla."
            .to_owned()
    })?;
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), value.clone()));
    }
    Ok(value)
}

#[cfg(target_os = "macos")]
fn read_claude_keychain() -> Option<Value> {
    use sha2::{Digest, Sha256};
    let custom_dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let service = match &custom_dir {
        None => "Claude Code-credentials".to_owned(),
        Some(dir) => {
            let digest = Sha256::digest(dir.to_string_lossy().as_bytes());
            let hex: String = digest.iter().take(4).map(|byte| format!("{byte:02x}")).collect();
            format!("Claude Code-credentials-{hex}")
        }
    };
    let account = std::env::var("USER").unwrap_or_else(|_| "unknown".into());
    let mut child = std::process::Command::new("/usr/bin/security")
        .args(["find-generic-password", "-a", &account, "-s", &service, "-w"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < Duration::from_secs(10) => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    parse_json_object(&reader.join().unwrap_or_default())
}

fn load_claude_session() -> Result<ClaudeSession, String> {
    parse_claude_credentials(&read_claude_credentials_value()?)
}

fn audio_too_long() -> String {
    "El audio es demasiado largo para este proveedor (máximo 20 minutos).".to_owned()
}

/// Decodes any audio into raw 16-bit mono little-endian PCM at 16 kHz.
fn to_pcm16_16k(bytes: &[u8], extension: &str) -> Result<Vec<u8>, String> {
    let looks_wav = bytes.len() >= 12 && &bytes[..4] == b"RIFF";
    if looks_wav || extension.eq_ignore_ascii_case("wav") {
        if let Ok(pcm) = crate::local_asr::wav_to_pcm16_16k(bytes) {
            if pcm.len() > MAX_SUBSCRIPTION_PCM_BYTES {
                return Err(audio_too_long());
            }
            return Ok(pcm);
        }
    }
    decode_with_ffmpeg(bytes, extension)
}

fn ffmpeg_demuxer(extension: &str) -> Option<&'static str> {
    match extension
        .trim_start_matches('.')
        .to_ascii_lowercase()
        .as_str()
    {
        "wav" => Some("wav"),
        "mp3" | "mpga" | "mpeg" => Some("mp3"),
        "m4a" | "mp4" => Some("mov"),
        "ogg" => Some("ogg"),
        "webm" => Some("matroska"),
        "flac" => Some("flac"),
        _ => None,
    }
}

fn decode_with_ffmpeg(bytes: &[u8], extension: &str) -> Result<Vec<u8>, String> {
    let demuxer = ffmpeg_demuxer(extension).ok_or_else(|| {
        "No se pudo reconocer el formato del audio para convertirlo. Probá con un archivo WAV u otro proveedor."
            .to_owned()
    })?;
    let binary = crate::lossless_upload::ffmpeg_binary().ok_or_else(|| {
        "Este proveedor necesita audio WAV para archivos que no son del micrófono. Convertí el archivo a WAV o usá otro proveedor."
            .to_owned()
    })?;
    // MP4/MOV/M4A keep their index (`moov`) wherever the muxer left it, often at
    // the end of camera and screen recordings. A pipe cannot seek back to it
    // ("partial file", no audio), so those go through a private temp file.
    let spooled = if demuxer == "mov" {
        Some(SpooledInput::write(bytes, extension)?)
    } else {
        None
    };
    // Same hardened ffmpeg pattern as convert.rs: fixed demuxer, one input
    // protocol, no video, first audio stream only, and no console window.
    let mut command = crate::replay::command(&binary);
    command.args([
        "-hide_banner",
        "-nostdin",
        "-nostats",
        "-loglevel",
        "error",
        "-protocol_whitelist",
        if spooled.is_some() { "file" } else { "pipe" },
        "-f",
        demuxer,
    ]);
    if demuxer == "mov" {
        command.args(["-enable_drefs", "0"]);
    }
    command.arg("-i");
    match &spooled {
        Some(file) => command.arg(&file.0),
        None => command.arg("pipe:0"),
    };
    command
        .args(["-map", "0:a:0", "-vn", "-ac", "1", "-ar", "16000", "-f", "s16le", "pipe:1"])
        .stdin(if spooled.is_some() { Stdio::null() } else { Stdio::piped() })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|_| "No se pudo iniciar la conversión de audio.".to_owned())?;
    let writer = match child.stdin.take() {
        Some(mut stdin) => {
            let input = bytes.to_vec();
            Some(std::thread::spawn(move || {
                let _ = stdin.write_all(&input);
            }))
        }
        None if spooled.is_some() => None,
        None => return Err("No se pudo preparar el audio para transcribir.".to_owned()),
    };
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "No se pudo preparar el audio para transcribir.".to_owned())?;
    let over_limit = Arc::new(AtomicBool::new(false));
    let over_flag = Arc::clone(&over_limit);
    let reader = std::thread::spawn(move || -> Result<Vec<u8>, String> {
        let mut output = Vec::new();
        let mut handle = stdout;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            match handle.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    if output.len() + n > MAX_SUBSCRIPTION_PCM_BYTES {
                        over_flag.store(true, Ordering::Relaxed);
                        return Err(audio_too_long());
                    }
                    output.extend_from_slice(&buffer[..n]);
                }
                Err(_) => return Err("No se pudo convertir el audio para transcribir.".to_owned()),
            }
        }
        Ok(output)
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if over_limit.load(Ordering::Relaxed)
                    || started.elapsed() >= FFMPEG_CONVERT_TIMEOUT
                {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    drop(spooled);
    let read_result = reader
        .join()
        .unwrap_or_else(|_| Err("No se pudo convertir el audio para transcribir.".to_owned()));
    match (status, read_result) {
        (Some(status), Ok(pcm)) if status.success() && !pcm.is_empty() => Ok(pcm),
        (_, Err(message)) if message == audio_too_long() => Err(message),
        _ => Err(
            "No se pudo convertir el audio a WAV 16 kHz mono para este proveedor. Probá con un archivo WAV o con otro proveedor."
                .to_owned(),
        ),
    }
}

/// A temp copy of an upload for demuxers that must seek; removed on drop.
struct SpooledInput(PathBuf);

impl SpooledInput {
    fn write(bytes: &[u8], extension: &str) -> Result<Self, String> {
        let ext: String = extension.chars().filter(char::is_ascii_alphanumeric).take(8).collect();
        let path = std::env::temp_dir().join(format!(
            "whispera-decode-{}.{}",
            uuid::Uuid::new_v4(),
            if ext.is_empty() { "mp4" } else { ext.as_str() }
        ));
        std::fs::write(&path, bytes)
            .map_err(|_| "No se pudo preparar el audio para transcribir.".to_owned())?;
        Ok(Self(path))
    }
}

impl Drop for SpooledInput {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn prepare_codex_wav(bytes: Vec<u8>, extension: &str) -> Result<Vec<u8>, String> {
    if crate::local_asr::pcm16_mono_slice(&bytes).is_some_and(|(rate, _)| rate == 16_000) {
        if bytes.len() > MAX_CODEX_WAV_BYTES {
            return Err("El audio es demasiado largo para Codex (máximo 24 MB en WAV).".to_owned());
        }
        return Ok(bytes);
    }
    let pcm = to_pcm16_16k(&bytes, extension)?;
    let wav = crate::audio::encode_pcm16_mono_wav(16_000, &pcm);
    if wav.len() > MAX_CODEX_WAV_BYTES {
        return Err("El audio es demasiado largo para Codex (máximo 24 MB en WAV).".to_owned());
    }
    Ok(wav)
}

#[cfg(test)]
fn ensure_wav_16k(bytes: &[u8], extension: &str) -> Result<Vec<u8>, String> {
    let pcm = to_pcm16_16k(bytes, extension)?;
    Ok(crate::audio::encode_pcm16_mono_wav(16_000, &pcm))
}

fn silent_wav() -> Vec<u8> {
    // 0.5 s of silence: enough for the endpoint to accept and validate the session.
    crate::audio::encode_pcm16_mono_wav(16_000, &vec![0u8; 16_000])
}

fn parse_subscription_text(body: &str, provider: &str) -> Result<Value, String> {
    let parsed: Value = serde_json::from_str(body)
        .map_err(|_| format!("{provider} devolvió una respuesta que no se pudo leer."))?;
    let text = parsed
        .get("text")
        .and_then(Value::as_str)
        .or_else(|| parsed.get("transcript").and_then(Value::as_str))
        .ok_or_else(|| format!("{provider} no devolvió texto."))?;
    Ok(json!({ "text": text, "words": [], "segments": [] }))
}

fn codex_reason(status: u16, body: &str) -> String {
    match status {
        401 | 403 => {
            "Codex rechazó la sesión de tu cuenta de ChatGPT o venció. Abrí una terminal, ejecutá `codex login` y volvé a intentar."
                .to_owned()
        }
        413 => "el audio supera el tamaño que acepta Codex (máximo 24 MB en WAV)".to_owned(),
        _ => crate::stt_providers::http_reason("Codex", status, body),
    }
}

fn redact_all(mut text: String, secrets: &[&str]) -> String {
    for secret in secrets {
        text = crate::stt_providers::redact(&text, Some(secret));
    }
    text
}

fn codex_network_failure(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "Tiempo de espera agotado al conectar con Codex. El audio original sigue disponible para reintentar."
            .to_owned()
    } else {
        "No se pudo conectar con Codex. El audio original sigue disponible para reintentar."
            .to_owned()
    }
}

fn codex_multipart(wav: Vec<u8>) -> Result<multipart::Form, String> {
    let part = multipart::Part::bytes(wav)
        .file_name("audio.wav")
        .mime_str("audio/wav")
        .map_err(|_| "No se pudo preparar el audio para Codex.".to_owned())?;
    Ok(multipart::Form::new()
        .part("file", part)
        .text("model", CODEX_MODEL))
}

pub async fn transcribe_codex(
    http: &reqwest::Client,
    profile: &SttProfile,
    bytes: Vec<u8>,
    extension: &str,
    _language: &str,
    _rules: &[Rule],
) -> Result<Value, String> {
    let session = load_codex_session()?;
    let extension = extension.to_owned();
    let wav = tauri::async_runtime::spawn_blocking(move || prepare_codex_wav(bytes, &extension))
        .await
        .map_err(|error| error.to_string())??;
    crate::trace::mark("codex: wav listo");
    let timeout = Duration::from_secs(profile.timeout_secs);
    let form = codex_multipart(wav)?;
    let response = http
        .post(CODEX_TRANSCRIBE_URL)
        .bearer_auth(&session.access_token)
        .header("chatgpt-account-id", &session.account_id)
        .header("originator", CODEX_ORIGINATOR)
        .timeout(timeout)
        .multipart(form)
        .send()
        .await
        .map_err(|error| codex_network_failure(&error))?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let secrets = [session.access_token.as_str(), session.account_id.as_str()];
        let message = format!(
            "No se pudo transcribir: {}. El audio original sigue disponible para reintentar.",
            codex_reason(status.as_u16(), &body)
        );
        return Err(redact_all(message, &secrets));
    }
    parse_subscription_text(&body, "Codex")
}

pub async fn test_codex() -> Result<SttTestResult, String> {
    let session = load_codex_session()?;
    let http = crate::stt_providers::http_client_builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(8))
        .build()
        .map_err(|_| "No se pudo iniciar la conexión de prueba.".to_owned())?;
    let started = Instant::now();
    let form = codex_multipart(silent_wav())?;
    let response = http
        .post(CODEX_TRANSCRIBE_URL)
        .bearer_auth(&session.access_token)
        .header("chatgpt-account-id", &session.account_id)
        .header("originator", CODEX_ORIGINATOR)
        .multipart(form)
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                "La prueba con Codex tardó demasiado. Probá de nuevo.".to_owned()
            } else {
                "No se pudo conectar con Codex. Revisá tu conexión a internet.".to_owned()
            }
        })?;
    let latency_ms = started.elapsed().as_millis() as u64;
    let status = response.status().as_u16();
    if response.status().is_success() {
        return Ok(SttTestResult {
            ok: true,
            status,
            latency_ms,
            message: format!("Conectado con Codex (cuenta ChatGPT) ({latency_ms} ms)"),
        });
    }
    let body = response.text().await.unwrap_or_default();
    let secrets = [session.access_token.as_str(), session.account_id.as_str()];
    Ok(SttTestResult {
        ok: false,
        status,
        latency_ms,
        message: redact_all(codex_reason(status, &body), &secrets),
    })
}

fn claude_url(language: &str, organization: Option<&str>) -> Result<String, String> {
    let mut url = reqwest::Url::parse(&format!("{CLAUDE_HOST}{CLAUDE_LISTEN_PATH}"))
        .map_err(|_| "La dirección del servicio de voz de Claude no es válida.".to_owned())?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("encoding", "linear16");
        query.append_pair("sample_rate", &CLAUDE_SAMPLE_RATE.to_string());
        query.append_pair("channels", "1");
        if !language.trim().is_empty() && language != "auto" {
            query.append_pair("language", language.trim());
        }
        query.append_pair("endpointing_ms", "300");
        query.append_pair("utterance_end_ms", "1000");
        query.append_pair("use_conversation_engine", "true");
        query.append_pair("client_platform", "desktop_app");
        query.append_pair("forward_interims", "typed");
        query.append_pair("use_case", "dictation");
        if let Some(org) = organization.filter(|org| !org.is_empty()) {
            query.append_pair("organization_uuid", org);
        }
    }
    Ok(url.into())
}

/// Dictionary terms as an ASCII JSON array in `x-config-keyterms`, matching
/// how Claude Code sends keyterms (non-ASCII goes as JSON `\u` escapes).
fn keyterms_header(terms: &[String]) -> Option<String> {
    let mut out = Vec::new();
    for term in terms
        .iter()
        .map(|term| term.trim())
        .filter(|term| !term.is_empty())
        .take(CLAUDE_MAX_KEYTERMS)
    {
        let mut quoted = String::from('"');
        for ch in term.chars().take(CLAUDE_MAX_KEYTERM_CHARS) {
            match ch {
                '"' => quoted.push_str(r#"\""#),
                '\\' => quoted.push_str(r"\\"),
                ' '..='~' => quoted.push(ch),
                _ => {
                    let mut buf = [0u16; 2];
                    for unit in ch.encode_utf16(&mut buf) {
                        quoted.push_str(&format!(r"\u{unit:04x}"));
                    }
                }
            }
        }
        quoted.push('"');
        out.push(quoted);
    }
    (!out.is_empty()).then(|| format!("[{}]", out.join(",")))
}

fn claude_connect_error(status: u16) -> String {
    match status {
        401 | 403 => format!(
            "Claude rechazó la sesión de Claude Code (HTTP {status}). Abrí una terminal, ejecutá `claude` y, adentro, `/login` con la cuenta de tu suscripción de Claude (Pro o Max); después volvé a intentar."
        ),
        429 => "Tu cuenta de Claude alcanzó el límite de uso. Esperá unos minutos y reintentá.".to_owned(),
        500..=599 => format!(
            "El servicio de voz de Claude no está disponible ahora (HTTP {status}). Probá de nuevo en unos minutos."
        ),
        _ => format!("Claude rechazó la conexión de voz (HTTP {status})."),
    }
}

async fn connect_claude(
    url: &str,
    token: &str,
    keyterms: Option<&str>,
    deadline: Instant,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, String> {
    let mut request = url
        .into_client_request()
        .map_err(|_| "La dirección del servicio de voz de Claude no es válida.".to_owned())?;
    {
        let headers = request.headers_mut();
        headers.insert(
            "Authorization",
            HeaderValue::from_str(&format!("Bearer {token}"))
                .map_err(|_| "La sesión de Claude Code no tiene un token válido.".to_owned())?,
        );
        headers.insert("anthropic-beta", HeaderValue::from_static(CLAUDE_BETA));
        if let Some(value) = keyterms {
            if let Ok(value) = HeaderValue::from_str(value) {
                headers.insert("x-config-keyterms", value);
            }
        }
    }
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .min(Duration::from_secs(12));
    if remaining.is_zero() {
        return Err("Tiempo de espera agotado al conectar con el servicio de voz de Claude.".into());
    }
    match tokio::time::timeout(remaining, connect_async(request)).await {
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(tokio_tungstenite::tungstenite::Error::Http(response))) => {
            Err(claude_connect_error(response.status().as_u16()))
        }
        Ok(Err(tokio_tungstenite::tungstenite::Error::Url(_))) => {
            Err("La dirección del servicio de voz de Claude no es válida.".into())
        }
        Ok(Err(_)) => Err(
            "No se pudo conectar con el servicio de voz de Claude. Revisá tu conexión a internet."
                .to_owned(),
        ),
        Err(_) => Err(
            "Tiempo de espera agotado al conectar con el servicio de voz de Claude.".to_owned(),
        ),
    }
}

type ClaudeSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A socket opened by `preconnect_claude`, with what it was opened for.
struct PreconnectedClaude {
    url: String,
    keyterms: Option<String>,
    socket: ClaudeSocket,
}

struct PendingClaude {
    generation: u64,
    started: Instant,
    socket: tokio::sync::oneshot::Receiver<Result<PreconnectedClaude, String>>,
}

/// An unused preconnected socket is closed after this, and never reused when older:
/// the voice service may drop a socket that carries no audio for long.
const CLAUDE_PRECONNECT_TTL: Duration = Duration::from_secs(8);
static CLAUDE_PENDING: Mutex<Option<PendingClaude>> = Mutex::new(None);
static CLAUDE_PENDING_GENERATION: AtomicU64 = AtomicU64::new(0);

fn claude_terms(rules: &[Rule]) -> Vec<String> {
    rules
        .iter()
        .filter(|rule| rule.enabled)
        .map(|rule| rule.target.trim().to_owned())
        .filter(|term| !term.is_empty())
        .collect()
}

fn close_in_background(mut socket: ClaudeSocket) {
    tauri::async_runtime::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_millis(300), socket.close(None)).await;
    });
}

/// Starts the Claude dictation handshake (TCP + TLS + WebSocket upgrade, ~250 ms
/// to the first byte from here) when the user releases the shortcut, so it runs
/// during the capture tail and the audio preparation instead of after them.
/// Credentials are read now, as for any request, and are not kept: only the open
/// socket waits, and it is closed unused after `CLAUDE_PRECONNECT_TTL`. Returns
/// whether a preconnect started (only when Claude is the active provider).
pub(crate) fn preconnect_claude(settings: &crate::storage::Settings, rules: &[Rule]) -> bool {
    use crate::stt_providers::SttProviderKind;
    if crate::stt_providers::active_profile(settings).kind != SttProviderKind::Claude {
        return false;
    }
    let language = settings.language.clone();
    let terms = claude_terms(rules);
    let generation = CLAUDE_PENDING_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let Ok(mut slot) = CLAUDE_PENDING.lock() else {
        return false;
    };
    if let Some(previous) = slot.replace(PendingClaude {
        generation,
        started: Instant::now(),
        socket: receiver,
    }) {
        discard_pending(previous);
    }
    drop(slot);
    tauri::async_runtime::spawn(async move {
        let opened = async {
            let session = tauri::async_runtime::spawn_blocking(load_claude_session)
                .await
                .map_err(|error| error.to_string())??;
            let url = claude_url(&language, session.organization.as_deref())?;
            let keyterms = keyterms_header(&terms);
            let deadline = Instant::now() + Duration::from_secs(12);
            let socket =
                connect_claude(&url, &session.access_token, keyterms.as_deref(), deadline).await?;
            Ok(PreconnectedClaude { url, keyterms, socket })
        }
        .await;
        if let Err(Ok(unclaimed)) = sender.send(opened) {
            close_in_background(unclaimed.socket);
        }
        tokio::time::sleep(CLAUDE_PRECONNECT_TTL).await;
        let expired = CLAUDE_PENDING.lock().ok().and_then(|mut slot| {
            if slot.as_ref().is_some_and(|pending| pending.generation == generation) {
                slot.take()
            } else {
                None
            }
        });
        if let Some(pending) = expired {
            discard_pending(pending);
        }
    });
    true
}

fn discard_pending(mut pending: PendingClaude) {
    // Still connecting: dropping the receiver makes the task close it on arrival.
    if let Ok(Ok(ready)) = pending.socket.try_recv() {
        close_in_background(ready.socket);
    }
}

/// The socket `preconnect_claude` opened, if it was opened for this same request
/// (language, organization and dictionary terms) and is still fresh. Waits for a
/// handshake in flight, which always started earlier than a new one would.
async fn take_preconnected(
    url: &str,
    keyterms: Option<&str>,
    deadline: Instant,
) -> Option<ClaudeSocket> {
    let pending = CLAUDE_PENDING.lock().ok()?.take()?;
    if pending.started.elapsed() >= CLAUDE_PRECONNECT_TTL {
        discard_pending(pending);
        return None;
    }
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .min(Duration::from_secs(12));
    match tokio::time::timeout(remaining, pending.socket).await {
        Ok(Ok(Ok(ready))) if ready.url == url && ready.keyterms.as_deref() == keyterms => {
            Some(ready.socket)
        }
        Ok(Ok(Ok(ready))) => {
            close_in_background(ready.socket);
            None
        }
        _ => None,
    }
}

#[derive(Default)]
struct ClaudeTranscript {
    utterances: Vec<String>,
    current: String,
}

enum ClaudeEvent {
    Ignore,
    /// `true` when it committed an utterance; `false` is a stale endpoint for silence.
    Endpoint(bool),
    Error(String),
}

impl ClaudeTranscript {
    fn push_text(&mut self, text: &str) -> ClaudeEvent {
        let Ok(message) = serde_json::from_str::<Value>(text) else {
            return ClaudeEvent::Ignore;
        };
        let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
        let data = message
            .get("data")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        match kind {
            "TranscriptInterim" | "TranscriptText" => {
                if !data.is_empty() {
                    self.current = data.to_owned();
                }
                ClaudeEvent::Ignore
            }
            "TranscriptEndpoint" => {
                let committed = !self.current.is_empty();
                if committed {
                    self.utterances.push(std::mem::take(&mut self.current));
                }
                ClaudeEvent::Endpoint(committed)
            }
            "TranscriptError" | "error" => {
                let raw = message
                    .get("data")
                    .or_else(|| message.get("description"))
                    .or_else(|| message.get("message"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let detail: String = raw.chars().filter(|c| !c.is_control()).take(180).collect();
                ClaudeEvent::Error(if detail.is_empty() {
                    "Claude no pudo transcribir el audio.".to_owned()
                } else {
                    format!("Claude no pudo transcribir el audio: {detail}")
                })
            }
            _ => ClaudeEvent::Ignore,
        }
    }

    fn text(&self) -> String {
        self.utterances
            .iter()
            .filter(|utterance| !utterance.is_empty())
            .map(String::as_str)
            .chain(
                (!self.current.is_empty())
                    .then_some(self.current.as_str()),
            )
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn drain_incoming(
    ws: &mut WebSocketStream<MaybeTlsStream<TcpStream>>,
    transcript: &mut ClaudeTranscript,
) -> Result<(), String> {
    // Poll only what is already queued: awaiting with a short timeout here
    // would pause the upload loop for every poll and slow long dictations down.
    loop {
        match ws.next().now_or_never() {
            Some(Some(Ok(Message::Text(text)))) => {
                if let ClaudeEvent::Error(message) = transcript.push_text(&text) {
                    return Err(message);
                }
            }
            Some(Some(Ok(Message::Close(_)))) | Some(None) => break,
            Some(Some(Ok(_))) => {}
            Some(Some(Err(_))) | None => break,
        }
    }
    Ok(())
}

async fn run_claude_socket(
    ws: &mut WebSocketStream<MaybeTlsStream<TcpStream>>,
    pcm: &[u8],
    deadline: Instant,
) -> Result<String, String> {
    let mut transcript = ClaudeTranscript::default();
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err("Tiempo de espera agotado al transcribir con Claude.".to_owned());
    }
    // One timeout covers the whole upload instead of allocating a timer for
    // every 100 ms audio frame.
    let send_all = async {
        let mut sent = 0usize;
        let mut frames = 0usize;
        while sent < pcm.len() {
            let end = (sent + CLAUDE_FRAME_BYTES).min(pcm.len());
            ws.send(Message::Binary(pcm[sent..end].to_vec().into()))
                .await
                .map_err(|_| CLAUDE_CONNECTION_CUT.to_owned())?;
            sent = end;
            frames += 1;
            // Drain immediately-available replies every half second of audio so
            // the socket never builds a backlog while this side keeps writing.
            if frames % 5 == 0 {
                drain_incoming(ws, &mut transcript)?;
            }
        }
        drain_incoming(ws, &mut transcript)?;
        ws.send(Message::Text(CLAUDE_CLOSE_STREAM.into()))
            .await
            .map_err(|_| CLAUDE_CONNECTION_CUT.to_owned())?;
        Ok::<(), String>(())
    };
    match tokio::time::timeout(remaining, send_all).await {
        Ok(Ok(())) => {}
        Ok(Err(message)) => return Err(message),
        Err(_) => return Err("Tiempo de espera agotado al transcribir con Claude.".to_owned()),
    }
    crate::trace::mark("claude: audio enviado");
    await_claude_final(ws, transcript, deadline).await
}

/// After `CloseStream`: reads the trailing interims and endpoints until the
/// service goes quiet, then closes the socket and returns the joined text.
async fn await_claude_final(
    ws: &mut WebSocketStream<MaybeTlsStream<TcpStream>>,
    mut transcript: ClaudeTranscript,
    deadline: Instant,
) -> Result<String, String> {
    let closed_at = Instant::now();
    let mut last_data = Instant::now();
    let mut endpoint_seen_at: Option<Instant> = None;
    let mut failure = None;
    loop {
        let now = Instant::now();
        if now >= deadline || closed_at.elapsed() >= CLAUDE_SAFETY_WINDOW {
            break;
        }
        let quiet_left = if let Some(at) = endpoint_seen_at {
            CLAUDE_QUIET_AFTER_ENDPOINT.saturating_sub(now.duration_since(at))
        } else {
            CLAUDE_QUIET_BEFORE_ENDPOINT.saturating_sub(now.duration_since(last_data))
        };
        if quiet_left.is_zero() {
            break;
        }
        let wait = quiet_left.min(Duration::from_millis(100));
        match tokio::time::timeout(wait, ws.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                last_data = Instant::now();
                match transcript.push_text(&text) {
                    ClaudeEvent::Endpoint(true) => {
                        // Even after committing an utterance, keep reading briefly:
                        // a full endpoint may still be followed by trailing text.
                        endpoint_seen_at = Some(Instant::now());
                    }
                    ClaudeEvent::Endpoint(false) => {
                        // Stale endpoint from a pause queued before CloseStream:
                        // ignore it and keep waiting for the real final response.
                        endpoint_seen_at = None;
                    }
                    ClaudeEvent::Error(message) => {
                        failure = Some(message);
                        break;
                    }
                    ClaudeEvent::Ignore => {
                        endpoint_seen_at = None;
                    }
                }
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) => break,
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(_))) => {
                if transcript.text().is_empty() {
                    failure =
                        Some(CLAUDE_CONNECTION_CUT.to_owned());
                }
                break;
            }
            Err(_) => continue,
        }
    }
    let _ = tokio::time::timeout(Duration::from_millis(300), ws.send(Message::Close(None))).await;
    if let Some(message) = failure {
        return Err(message);
    }
    Ok(transcript.text())
}

async fn claude_ws_transcribe(
    session: &ClaudeSession,
    pcm: Vec<u8>,
    language: &str,
    rules: &[Rule],
    timeout: Duration,
) -> Result<String, String> {
    let url = claude_url(language, session.organization.as_deref())?;
    let keyterms = keyterms_header(&claude_terms(rules));
    let deadline = Instant::now() + timeout;
    if let Some(mut ws) = take_preconnected(&url, keyterms.as_deref(), deadline).await {
        crate::trace::mark("claude: socket precalentado");
        match run_claude_socket(&mut ws, &pcm, deadline).await {
            // The service dropped the socket before any text came back: the audio
            // is still in memory, so open a new one once instead of failing.
            Err(message) if message == CLAUDE_CONNECTION_CUT => {}
            other => return other,
        }
    }
    let mut ws = connect_claude(&url, &session.access_token, keyterms.as_deref(), deadline).await?;
    crate::trace::mark("claude: socket conectado");
    run_claude_socket(&mut ws, &pcm, deadline).await
}

pub async fn transcribe_claude(
    profile: &SttProfile,
    bytes: Vec<u8>,
    extension: &str,
    language: &str,
    rules: &[Rule],
) -> Result<Value, String> {
    let extension = extension.to_owned();
    let language = language.to_owned();
    let rules = rules.to_vec();
    let timeout = Duration::from_secs(profile.timeout_secs);
    let session = tauri::async_runtime::spawn_blocking(load_claude_session)
        .await
        .map_err(|error| error.to_string())??;
    crate::trace::mark("claude: credenciales");
    let pcm = tauri::async_runtime::spawn_blocking(move || to_pcm16_16k(&bytes, &extension))
        .await
        .map_err(|error| error.to_string())??;
    crate::trace::mark("claude: pcm listo");
    let text = claude_ws_transcribe(&session, pcm, &language, &rules, timeout)
        .await
        .map_err(|error| crate::stt_providers::redact(&error, Some(&session.access_token)))?;
    Ok(json!({ "text": text, "words": [], "segments": [] }))
}

pub async fn test_claude() -> Result<SttTestResult, String> {
    let session = tauri::async_runtime::spawn_blocking(load_claude_session)
        .await
        .map_err(|error| error.to_string())??;
    let url = claude_url("es", session.organization.as_deref())?;
    let started = Instant::now();
    let deadline = started + Duration::from_secs(12);
    let mut ws = connect_claude(&url, &session.access_token, None, deadline)
        .await
        .map_err(|error| crate::stt_providers::redact(&error, Some(&session.access_token)))?;
    let latency_ms = started.elapsed().as_millis() as u64;
    let _ = tokio::time::timeout(Duration::from_millis(400), ws.send(Message::Close(None))).await;
    Ok(SttTestResult {
        ok: true,
        status: 101,
        latency_ms,
        message: format!("Conectado con Claude (cuenta de Claude Code) ({latency_ms} ms)"),
    })
}

/// Claude dictation streamed while the user is still speaking: the socket opens
/// when the take starts, the captured audio goes out in real time and every
/// interim reaches `on_partial`, so the pill shows the words as they are said.
/// At stop only the last frames and `CloseStream` remain, so the final text is
/// ready almost at once. Any failure (credentials, a cut socket, the 20 minute
/// cap) makes `finish` return `None` and the take goes through the ordinary
/// upload of the durable PCM instead, so nothing is lost.
pub struct ClaudeLive {
    stop: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    result: Option<tokio::sync::oneshot::Receiver<Option<String>>>,
}

/// Longest take the live socket carries; longer ones go through the split upload.
const CLAUDE_LIVE_MAX_PCM_BYTES: u64 = (MAX_SUBSCRIPTION_PCM_BYTES as u64) - 16_000 * 2 * 30;
/// Silence sent while paused so the service does not drop an idle socket.
const CLAUDE_LIVE_KEEPALIVE: Duration = Duration::from_secs(2);
const CLAUDE_LIVE_POLL: Duration = Duration::from_millis(60);
const CLAUDE_LIVE_ORPHAN: Duration = Duration::from_secs(8);

impl ClaudeLive {
    pub fn start(
        session_dir: PathBuf,
        language: String,
        rules: Vec<Rule>,
        timeout: Duration,
        on_partial: impl Fn(String) + Send + Sync + 'static,
        still_active: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let (stop_flag, cancel_flag) = (stop.clone(), cancel.clone());
        tauri::async_runtime::spawn(async move {
            let text = run_claude_live(
                session_dir,
                language,
                rules,
                timeout,
                stop_flag,
                cancel_flag,
                on_partial,
                still_active,
            )
            .await
            .map_err(|_| crate::trace::mark("claude en vivo: sin texto; sigue la subida normal"))
            .ok()
            .filter(|text| !text.trim().is_empty());
            let _ = sender.send(text);
        });
        Self {
            stop,
            cancel,
            result: Some(receiver),
        }
    }

    pub fn abort(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.stop.store(true, Ordering::SeqCst);
        self.result = None;
    }

    pub async fn finish(&mut self) -> Option<String> {
        self.stop.store(true, Ordering::SeqCst);
        self.result.take()?.await.ok().flatten()
    }
}

impl Drop for ClaudeLive {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn live_period_bytes(rate: u32) -> usize {
    let (mut a, mut b) = (u64::from(rate.max(1)), 16_000u64);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    ((u64::from(rate.max(1)) / a).max(1) as usize) * 2
}

fn pcm16_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        let value = (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

/// Reads what the recorder appended to `audio.pcm` since `offset` (whole
/// resampler periods while recording, everything once stopped) as 16 kHz PCM.
fn read_live_pcm(path: &Path, offset: &mut u64, rate: u32, stopping: bool) -> Result<Vec<u8>, String> {
    use std::io::{Seek, SeekFrom};
    let len = match std::fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(_) if !stopping => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let available = (len.saturating_sub(*offset) as usize) & !1;
    let period = live_period_bytes(rate);
    let take = if stopping { available } else { available / period * period };
    if take == 0 {
        return Ok(Vec::new());
    }
    let mut file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    file.seek(SeekFrom::Start(*offset)).map_err(|error| error.to_string())?;
    let mut raw = vec![0u8; take];
    file.read_exact(&mut raw).map_err(|error| error.to_string())?;
    *offset += take as u64;
    Ok(pcm16_bytes(&crate::local_asr::resample_le_i16_mono_to_16k(&raw, rate)))
}

#[allow(clippy::too_many_arguments)]
async fn run_claude_live(
    session_dir: PathBuf,
    language: String,
    rules: Vec<Rule>,
    timeout: Duration,
    stop: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    on_partial: impl Fn(String) + Send + Sync,
    still_active: impl Fn() -> bool + Send + Sync,
) -> Result<String, String> {
    let session = tauri::async_runtime::spawn_blocking(load_claude_session)
        .await
        .map_err(|error| error.to_string())??;
    let url = claude_url(&language, session.organization.as_deref())?;
    let keyterms = keyterms_header(&claude_terms(&rules));
    let mut ws = connect_claude(
        &url,
        &session.access_token,
        keyterms.as_deref(),
        Instant::now() + Duration::from_secs(12),
    )
    .await
    .map_err(|error| crate::stt_providers::redact(&error, Some(&session.access_token)))?;
    drop(session);
    crate::trace::mark("claude en vivo: socket conectado");

    let manifest_path = session_dir.join("session.json");
    let pcm_path = session_dir.join("audio.pcm");
    let wait_until = Instant::now() + Duration::from_secs(3);
    let rate = loop {
        if cancel.load(Ordering::SeqCst) {
            close_in_background(ws);
            return Err("cancelada".into());
        }
        if let Some(rate) = std::fs::read(&manifest_path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<crate::audio::Manifest>(&raw).ok())
            .map(|manifest| manifest.sample_rate)
            .filter(|rate| *rate > 0)
        {
            break rate;
        }
        if Instant::now() >= wait_until {
            close_in_background(ws);
            return Err("la grabación no empezó a tiempo".into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    let mut transcript = ClaudeTranscript::default();
    let mut shown = String::new();
    let mut offset = 0u64;
    let mut sent_audio = false;
    let mut last_send = Instant::now();
    let mut inactive_since: Option<Instant> = None;
    let publish = |transcript: &ClaudeTranscript, shown: &mut String| {
        let text = transcript.text();
        if !text.is_empty() && text != *shown {
            shown.clone_from(&text);
            on_partial(text);
        }
    };
    loop {
        if cancel.load(Ordering::SeqCst) {
            close_in_background(ws);
            return Err("cancelada".into());
        }
        let stopping = stop.load(Ordering::SeqCst);
        if !stopping {
            if still_active() {
                inactive_since = None;
            } else if inactive_since.get_or_insert_with(Instant::now).elapsed() >= CLAUDE_LIVE_ORPHAN {
                close_in_background(ws);
                return Err("la grabación terminó sin detenerse".into());
            }
        }
        let pcm = read_live_pcm(&pcm_path, &mut offset, rate, stopping)?;
        if offset > CLAUDE_LIVE_MAX_PCM_BYTES * u64::from(rate) / 16_000 {
            close_in_background(ws);
            return Err(audio_too_long());
        }
        let frames: Vec<&[u8]> = if !pcm.is_empty() {
            pcm.chunks(CLAUDE_FRAME_BYTES).collect()
        } else if sent_audio && !stopping && last_send.elapsed() >= CLAUDE_LIVE_KEEPALIVE {
            static SILENCE: [u8; CLAUDE_FRAME_BYTES] = [0; CLAUDE_FRAME_BYTES];
            vec![&SILENCE[..]]
        } else {
            Vec::new()
        };
        for frame in frames {
            tokio::time::timeout(Duration::from_secs(10), ws.send(Message::Binary(frame.to_vec().into())))
                .await
                .map_err(|_| CLAUDE_CONNECTION_CUT.to_owned())?
                .map_err(|_| CLAUDE_CONNECTION_CUT.to_owned())?;
            sent_audio = true;
            last_send = Instant::now();
        }
        drain_incoming(&mut ws, &mut transcript)?;
        publish(&transcript, &mut shown);
        if stopping {
            break;
        }
        tokio::time::sleep(CLAUDE_LIVE_POLL).await;
    }
    if !sent_audio {
        close_in_background(ws);
        return Err("sin audio".into());
    }
    ws.send(Message::Text(CLAUDE_CLOSE_STREAM.into()))
        .await
        .map_err(|_| CLAUDE_CONNECTION_CUT.to_owned())?;
    crate::trace::mark("claude en vivo: audio enviado");
    await_claude_final(&mut ws, transcript, Instant::now() + timeout.min(Duration::from_secs(30))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_claude_reads_whole_resampler_periods_and_everything_at_stop() {
        assert_eq!(live_period_bytes(16_000), 2);
        assert_eq!(live_period_bytes(48_000), 6);
        assert_eq!(live_period_bytes(44_100), 882);
        let dir = std::env::temp_dir().join(format!("whispera-live-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("audio.pcm");
        let missing = read_live_pcm(&path, &mut 0, 48_000, false).unwrap();
        assert!(missing.is_empty(), "no audio yet is not an error while recording");
        let samples: Vec<u8> = (0..4_801i16).flat_map(|s| (s % 200 * 50).to_le_bytes()).collect();
        std::fs::write(&path, &samples).unwrap();
        let mut offset = 0;
        let first = read_live_pcm(&path, &mut offset, 48_000, false).unwrap();
        assert_eq!(offset, 4_800 * 2, "only whole 3-sample periods while recording");
        assert_eq!(first.len(), 1_600 * 2);
        let rest = read_live_pcm(&path, &mut offset, 48_000, true).unwrap();
        assert_eq!(offset, samples.len() as u64);
        assert!(rest.len() <= 2);
        assert_eq!(pcm16_bytes(&[1.5, -1.5, 0.0]), [255, 127, 1, 128, 0, 0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn fake_jwt(payload: &Value) -> String {
        let encode = |bytes: &[u8]| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
        };
        format!(
            "{}.{}.sig",
            encode(br#"{"alg":"none"}"#),
            encode(payload.to_string().as_bytes())
        )
    }

    #[test]
    fn codex_auth_accepts_only_chatgpt_sessions() {
        for text in [
            r#"{"auth_mode":"apikey","OPENAI_API_KEY":"sk-test-123456"}"#,
            r#"{"OPENAI_API_KEY":"sk-test-123456"}"#,
        ] {
            let error = parse_codex_auth(text).unwrap_err();
            assert!(error.contains("clave API"), "{error}");
            assert!(error.contains("codex login"), "{error}");
        }

        let chatgpt = parse_codex_auth(
            r#"{"tokens":{"access_token":"not-a-jwt","account_id":"acc-1"}}"#,
        )
        .unwrap();
        assert_eq!(
            chatgpt,
            CodexSession {
                access_token: "not-a-jwt".into(),
                account_id: "acc-1".into()
            }
        );

        let token = fake_jwt(&json!({
            "exp": now_unix_secs() + 3600,
            CHATGPT_AUTH_CLAIM: { "chatgpt_account_id": "acc-claim" }
        }));
        let from_claim = parse_codex_auth(
            &json!({ "tokens": { "access_token": token } }).to_string(),
        )
        .unwrap();
        assert_eq!(
            from_claim,
            CodexSession {
                access_token: token,
                account_id: "acc-claim".into()
            }
        );
    }

    #[test]
    fn codex_auth_rejects_expired_or_incomplete_sessions() {
        let expired = fake_jwt(&json!({
            "exp": now_unix_secs() - 10,
            CHATGPT_AUTH_CLAIM: { "chatgpt_account_id": "acc-claim" }
        }));
        let error = parse_codex_auth(
            &json!({ "tokens": { "access_token": expired } }).to_string(),
        )
        .unwrap_err();
        assert!(error.contains("venció"), "{error}");
        assert!(error.contains("codex login"), "{error}");

        assert!(parse_codex_auth("{roto").is_err());
        assert!(parse_codex_auth(r#"{"tokens":{}}"#).is_err());
        let api_key = parse_codex_auth(r#"{"auth_mode":"apikey"}"#).unwrap_err();
        assert!(api_key.contains("clave API"), "{api_key}");
    }

    #[test]
    fn claude_credentials_check_expiry_without_requiring_the_voice_scope() {
        let valid = json!({
            "claudeAiOauth": {
                "accessToken": "token-1",
                "expiresAt": now_ms() + 3_600_000,
                "organizationUuid": "org-1",
                "scopes": ["user:inference", "user:voice"]
            }
        });
        let session = parse_claude_credentials(&valid).unwrap();
        assert_eq!(session.access_token, "token-1");
        assert_eq!(session.organization.as_deref(), Some("org-1"));

        // Claude Code's own login has no `user:voice` and its `/voice` dictation still
        // works: the server accepts it, so a session without that scope is usable.
        let no_voice = parse_claude_credentials(&json!({
            "claudeAiOauth": {
                "accessToken": "token-1",
                "expiresAt": now_ms() + 3_600_000,
                "scopes": ["user:inference", "user:sessions:claude_code"]
            }
        }))
        .unwrap();
        assert_eq!(no_voice.access_token, "token-1");
        assert!(!claude_connect_error(403).contains("voice call"));
        assert!(claude_connect_error(401).contains("/login"));

        let expired = parse_claude_credentials(&json!({
            "claudeAiOauth": {
                "accessToken": "token-1",
                "expiresAt": now_ms() - 1_000,
                "scopes": ["user:voice"]
            }
        }))
        .unwrap_err();
        assert!(expired.contains("venció"), "{expired}");
        assert!(parse_claude_credentials(&json!({})).is_err());
    }

    #[test]
    fn claude_url_and_keyterms_match_the_voice_protocol() {
        let url = claude_url("es", Some("org-1")).unwrap();
        for part in [
            "wss://api.anthropic.com/api/ws/speech_to_text/voice_stream",
            "encoding=linear16",
            "sample_rate=16000",
            "channels=1",
            "language=es",
            "endpointing_ms=300",
            "utterance_end_ms=1000",
            "use_conversation_engine=true",
            "client_platform=desktop_app",
            "forward_interims=typed",
            "use_case=dictation",
            "organization_uuid=org-1",
        ] {
            assert!(url.contains(part), "Missing {part} in {url}");
        }
        let auto = claude_url("auto", None).unwrap();
        assert!(!auto.contains("language="), "{auto}");
        assert!(!auto.contains("organization_uuid="), "{auto}");

        let terms = vec![
            "Whispera".to_string(),
            " diseño \"A\" ".to_string(),
            String::new(),
        ];
        let header = keyterms_header(&terms).unwrap();
        assert_eq!(
            header,
            concat!(r#"["Whispera","dise"#, r"\u00f1", r#"o \"A\""]"#)
        );
        assert!(header.is_ascii());
        assert_eq!(
            serde_json::from_str::<Vec<String>>(&header).unwrap()[1],
            "diseño \"A\""
        );
        assert!(keyterms_header(&[]).is_none());
        let many: Vec<String> = (0..80).map(|i| format!("w{i}")).collect();
        let parsed: Vec<String> = serde_json::from_str(&keyterms_header(&many).unwrap()).unwrap();
        assert_eq!(parsed.len(), CLAUDE_MAX_KEYTERMS);
    }

    #[test]
    fn claude_transcript_accumulates_utterances_and_reports_errors() {
        let mut transcript = ClaudeTranscript::default();
        assert!(matches!(
            transcript.push_text(r#"{"type":"TranscriptInterim","data":"hola"}"#),
            ClaudeEvent::Ignore
        ));
        assert_eq!(transcript.text(), "hola");
        assert!(matches!(
            transcript.push_text(r#"{"type":"TranscriptText","data":"Hola mundo"}"#),
            ClaudeEvent::Ignore
        ));
        assert_eq!(transcript.text(), "Hola mundo");
        assert!(matches!(
            transcript.push_text(r#"{"type":"TranscriptEndpoint"}"#),
            ClaudeEvent::Endpoint(true)
        ));
        assert!(matches!(
            transcript.push_text(r#"{"type":"TranscriptEndpoint"}"#),
            ClaudeEvent::Endpoint(false)
        ));
        assert_eq!(transcript.text(), "Hola mundo");
        assert!(matches!(
            transcript.push_text(r#"{"type":"TranscriptText","data":"chau"}"#),
            ClaudeEvent::Ignore
        ));
        assert_eq!(transcript.text(), "Hola mundo chau");
        assert!(matches!(
            transcript.push_text("not json"),
            ClaudeEvent::Ignore
        ));
        match transcript.push_text(r#"{"type":"TranscriptError","data":"hubo un problema"}"#) {
            ClaudeEvent::Error(message) => assert!(message.contains("hubo un problema")),
            _ => panic!("TranscriptError must surface as an error"),
        }
    }

    #[test]
    fn wav_audio_is_normalized_to_16k_pcm_and_wav() {
        let pcm: Vec<u8> = (0..16_000)
            .flat_map(|i| ((i % 200) as i16 - 100).to_le_bytes())
            .collect();
        let wav = crate::audio::encode_pcm16_mono_wav(16_000, &pcm);
        let normalized = to_pcm16_16k(&wav, "wav").unwrap();
        assert_eq!(normalized, pcm);
        assert_eq!(prepare_codex_wav(wav.clone(), "wav").unwrap(), wav);
        assert_eq!(ffmpeg_demuxer("m4a"), Some("mov"));
        assert_eq!(ffmpeg_demuxer("MP3"), Some("mp3"));
        assert_eq!(ffmpeg_demuxer("exe"), None);
        let rebuilt = ensure_wav_16k(&wav, "wav").unwrap();
        assert_eq!(&rebuilt[..4], b"RIFF");
        assert_eq!(
            crate::local_asr::wav_to_pcm16_16k(&rebuilt).unwrap(),
            pcm
        );

        let at_48k: Vec<u8> = (0..48_000)
            .flat_map(|i| ((i % 200) as i16 - 100).to_le_bytes())
            .collect();
        let wav_48k = crate::audio::encode_pcm16_mono_wav(48_000, &at_48k);
        let downsampled = to_pcm16_16k(&wav_48k, "wav").unwrap();
        assert!((downsampled.len() as i64 - 32_000).abs() <= 16, "{}", downsampled.len());
    }

    #[test]
    fn subscription_profiles_need_no_key_url_or_model() {
        let profile = SttProfile {
            id: "claude".into(),
            name: "Claude".into(),
            kind: crate::stt_providers::SttProviderKind::Claude,
            base_url: String::new(),
            model: String::new(),
            auth_mode: crate::stt_providers::SttAuthMode::None,
            auth_header: String::new(),
            extra_headers: Default::default(),
            response_format: "auto".into(),
            timeout_secs: 120,
        };
        assert!(profile.validate().is_ok());
        assert!(!profile.requires_key());
        assert!(crate::stt_providers::is_subscription_kind(&profile.kind));
        assert!(crate::stt_providers::is_subscription_kind(
            &crate::stt_providers::SttProviderKind::Codex
        ));
        assert!(!crate::stt_providers::is_subscription_kind(
            &crate::stt_providers::SttProviderKind::OpenaiCompat
        ));
        let mut with_headers = profile.clone();
        with_headers.extra_headers.insert("X-Test".into(), "1".into());
        assert!(with_headers.validate().is_err());
        let mut short_timeout = profile;
        short_timeout.timeout_secs = 5;
        assert!(short_timeout.validate().is_err());
    }

    /// Manual check against the real sessions on this computer:
    /// `cargo test cli_stt -- --ignored --nocapture live_subscription_connections`
    #[test]
    #[ignore = "usa las sesiones reales de Codex y Claude de este equipo"]
    fn live_subscription_connections() {
        if std::env::var("WHISPERA_LIVE_SUBSCRIPTIONS").ok().as_deref() != Some("1") {
            println!("Saltado: definí WHISPERA_LIVE_SUBSCRIPTIONS=1 para usar las sesiones reales.");
            return;
        }
        println!("codex ready: {} ({})", codex_ready(), codex_problem());
        println!("claude ready: {} ({})", claude_ready(), claude_problem());
        if codex_ready() {
            match tauri::async_runtime::block_on(test_codex()) {
                Ok(result) => println!(
                    "codex test: ok={} status={} {} ms {}",
                    result.ok, result.status, result.latency_ms, result.message
                ),
                Err(error) => println!("codex test error: {error}"),
            }
        }
        if claude_ready() {
            match tauri::async_runtime::block_on(test_claude()) {
                Ok(result) => println!(
                    "claude test: ok={} status={} {} ms {}",
                    result.ok, result.status, result.latency_ms, result.message
                ),
                Err(error) => println!("claude test error: {error}"),
            }
        }
    }

    fn run_socket_against(server_messages: Vec<&'static str>, keep_open: bool) -> String {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut socket = tokio_tungstenite::tungstenite::accept(stream).unwrap();
            let mut frames = 0usize;
            let mut streamed = 0usize;
            let mut saw_close_stream = false;
            loop {
                match socket.read().unwrap() {
                    Message::Binary(payload) => {
                        assert!(!payload.is_empty() && payload.len() <= CLAUDE_FRAME_BYTES);
                        streamed += payload.len();
                        frames += 1;
                    }
                    Message::Text(text) => {
                        if text.to_string() == CLAUDE_CLOSE_STREAM {
                            saw_close_stream = true;
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            assert!(frames >= 2, "audio frames were not streamed");
            assert_eq!(streamed, CLAUDE_FRAME_BYTES * 2 + 100);
            for message in server_messages {
                socket
                    .send(Message::Text(message.into()))
                    .unwrap();
            }
            if keep_open {
                while let Ok(message) = socket.read() {
                    if matches!(message, Message::Close(_)) {
                        break;
                    }
                }
            } else {
                let _ = socket.close(None);
            }
            saw_close_stream
        });
        let mut ws = tauri::async_runtime::block_on(async {
            let url = format!("ws://{addr}");
            connect_async(url.as_str()).await.unwrap().0
        });
        let pcm = vec![0u8; CLAUDE_FRAME_BYTES * 2 + 100];
        let text = tauri::async_runtime::block_on(run_claude_socket(
            &mut ws,
            &pcm,
            Instant::now() + Duration::from_secs(10),
        ))
        .unwrap();
        assert!(server.join().unwrap());
        text
    }

    /// Upload cost of one minute of dictation against a local socket, measured with
    /// `crate::trace` like a real take. Loopback without TLS: it shows the client-side
    /// overhead per frame (copies, flushes, syscalls), not network latency.
    /// `cargo test claude_socket_upload_bench -- --ignored --nocapture --test-threads=1`
    #[test]
    #[ignore = "medición manual de rendimiento"]
    fn claude_socket_upload_bench() {
        use std::net::TcpListener;
        const SECONDS: usize = 60;
        const RUNS: usize = 7;
        let pcm_len = SECONDS * CLAUDE_SAMPLE_RATE as usize * 2;
        let mut sent_ms = Vec::new();
        let mut total_ms = Vec::new();
        for _ in 0..RUNS {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                let mut socket = tokio_tungstenite::tungstenite::accept(stream).unwrap();
                let mut received = 0usize;
                loop {
                    match socket.read().unwrap() {
                        Message::Binary(payload) => {
                            assert!(payload.len() <= CLAUDE_FRAME_BYTES);
                            received += payload.len();
                        }
                        Message::Text(text) if text.as_str() == CLAUDE_CLOSE_STREAM => break,
                        Message::Close(_) => break,
                        _ => {}
                    }
                }
                socket
                    .send(Message::Text(r#"{"type":"TranscriptText","data":"listo"}"#.into()))
                    .unwrap();
                socket
                    .send(Message::Text(r#"{"type":"TranscriptEndpoint"}"#.into()))
                    .unwrap();
                let _ = socket.close(None);
                while socket.read().is_ok() {}
                received
            });
            let pcm = vec![1u8; pcm_len];
            let mut ws = tauri::async_runtime::block_on(async {
                connect_async(format!("ws://{addr}").as_str()).await.unwrap().0
            });
            crate::trace::begin();
            let text = tauri::async_runtime::block_on(run_claude_socket(
                &mut ws,
                &pcm,
                Instant::now() + Duration::from_secs(30),
            ))
            .unwrap();
            crate::trace::mark("texto");
            let line = crate::trace::finish();
            assert_eq!(text, "listo");
            assert_eq!(server.join().unwrap(), pcm_len);
            let stage = |name: &str| -> u128 {
                line.split(" · ")
                    .find_map(|part| part.strip_prefix(name)?.trim().parse().ok())
                    .unwrap_or_else(|| panic!("falta {name} en {line}"))
            };
            sent_ms.push(stage("claude: audio enviado"));
            total_ms.push(stage("texto"));
            println!("{line}");
        }
        sent_ms.sort_unstable();
        total_ms.sort_unstable();
        println!(
            "mediana {SECONDS} s de audio: envío {} ms, texto {} ms",
            sent_ms[RUNS / 2],
            total_ms[RUNS / 2]
        );
    }

    #[test]
    fn preconnected_claude_socket_is_reused_only_for_the_same_request() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (stream, _) = listener.accept().unwrap();
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                std::thread::spawn(move || {
                    let mut socket = tokio_tungstenite::tungstenite::accept(stream).unwrap();
                    while socket.read().is_ok() {}
                });
            }
        });
        let open = |url: &str, keyterms: Option<&str>, age: Duration| {
            let socket = tauri::async_runtime::block_on(async {
                connect_async(format!("ws://{addr}").as_str()).await.unwrap().0
            });
            let (sender, receiver) = tokio::sync::oneshot::channel();
            let _ = sender.send(Ok(PreconnectedClaude {
                url: url.to_owned(),
                keyterms: keyterms.map(str::to_owned),
                socket,
            }));
            *CLAUDE_PENDING.lock().unwrap() = Some(PendingClaude {
                generation: 0,
                started: Instant::now() - age,
                socket: receiver,
            });
        };
        let deadline = || Instant::now() + Duration::from_secs(5);
        let take = |url: &str, keyterms: Option<&str>| {
            tauri::async_runtime::block_on(take_preconnected(url, keyterms, deadline())).is_some()
        };
        open("wss://a", Some("[\"Whispera\"]"), Duration::ZERO);
        assert!(take("wss://a", Some("[\"Whispera\"]")));
        assert!(CLAUDE_PENDING.lock().unwrap().is_none(), "a socket is used once");
        assert!(!take("wss://a", Some("[\"Whispera\"]")));
        open("wss://a", None, Duration::ZERO);
        assert!(!take("wss://b", None), "another language or organization");
        open("wss://a", None, CLAUDE_PRECONNECT_TTL);
        assert!(!take("wss://a", None), "too old to trust");
        server.join().unwrap();
    }

    #[test]
    fn claude_socket_streams_pcm_waits_for_endpoint_and_returns_text() {
        let text = run_socket_against(
            vec![
                r#"{"type":"TranscriptInterim","data":"hola"}"#,
                r#"{"type":"TranscriptText","data":"Hola mundo"}"#,
                r#"{"type":"TranscriptEndpoint"}"#,
            ],
            false,
        );
        assert_eq!(text, "Hola mundo");
    }

    #[test]
    fn claude_socket_keeps_final_text_after_a_stale_endpoint() {
        // A TranscriptEndpoint from an earlier pause may still be queued when
        // CloseStream is sent; it must not cut off the final TranscriptText.
        let text = run_socket_against(
            vec![
                r#"{"type":"TranscriptEndpoint"}"#,
                r#"{"type":"TranscriptText","data":"última frase"}"#,
                r#"{"type":"TranscriptEndpoint"}"#,
            ],
            true,
        );
        assert_eq!(text, "última frase");
    }

    #[test]
    fn subscription_errors_redact_tokens() {
        let redacted = redact_all(
            "falló con token sk-secreta-123 y cuenta acc-123456".to_owned(),
            &["sk-secreta-123", "acc-123456"],
        );
        assert!(!redacted.contains("sk-secreta-123"));
        assert!(!redacted.contains("acc-123456"));
        assert!(redacted.contains("***"));
        assert!(codex_reason(429, "").contains("límite de uso"));
    }
}
