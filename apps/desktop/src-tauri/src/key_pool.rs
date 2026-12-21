//! Several API keys per provider profile, used in turn.
//!
//! The first key keeps its historical keyring account (`groq` or
//! `stt:<profile>`); extra keys live next to it as `<account>#2` .. `#8` in the
//! same OS credential store. Keys never reach `settings.json`, logs or the UI:
//! the UI only sees a slot number and the last four characters.
//!
//! When a provider answers 429 (rate limit or exhausted quota) the key that
//! made the request is put to rest until the moment the provider asked for
//! (`retry-after`, Groq's "try again in 7m12s", a daily quota) and the same
//! upload is sent again with the next key, so the user never has to step in.
//! The rest periods are kept in memory by key fingerprint (a truncated SHA-256),
//! so they survive a key being re-ordered but are forgotten on restart, which
//! only costs one extra 429.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use sha2::{Digest, Sha256};

/// Slots per profile, the first one included.
pub const MAX_KEYS: u8 = 8;
/// A 429 without any hint: wait one minute before reusing that key.
const DEFAULT_REST: Duration = Duration::from_secs(60);
/// A quota that only resets with the day.
const DAILY_REST: Duration = Duration::from_secs(60 * 60);
/// A key the provider rejected (revoked, no permission) is skipped for a while.
const REJECTED_REST: Duration = Duration::from_secs(6 * 60 * 60);
/// Never trust a hint longer than a day.
const MAX_REST: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RestReason {
    RateLimited,
    Rejected,
}

#[derive(Clone, Copy, Debug)]
struct Rest {
    until: SystemTime,
    reason: RestReason,
}

fn rests() -> &'static Mutex<HashMap<String, Rest>> {
    static RESTS: OnceLock<Mutex<HashMap<String, Rest>>> = OnceLock::new();
    RESTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A short, non-reversible identifier of a key, for the rest registry only.
pub fn fingerprint(key: &str) -> String {
    let digest = Sha256::digest(key.trim().as_bytes());
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

fn rest_of(key: &str) -> Option<Rest> {
    let fp = fingerprint(key);
    let mut map = rests().lock().ok()?;
    match map.get(&fp).copied() {
        Some(rest) if rest.until > SystemTime::now() => Some(rest),
        Some(_) => {
            map.remove(&fp);
            None
        }
        None => None,
    }
}

pub fn is_resting(key: &str) -> bool {
    rest_of(key).is_some()
}

pub fn rest(key: &str, duration: Duration, reason: RestReason) {
    let until = SystemTime::now() + duration.min(MAX_REST);
    if let Ok(mut map) = rests().lock() {
        map.insert(fingerprint(key), Rest { until, reason });
    }
}

pub fn clear_rest(key: &str) {
    if let Ok(mut map) = rests().lock() {
        map.remove(&fingerprint(key));
    }
}

/// How long the provider asked to wait, from its headers and error body.
/// Groq sends `retry-after` (seconds) and says "Please try again in 7m12.5s";
/// OpenAI-style APIs send `x-ratelimit-reset-requests` / `-tokens` ("1m30s").
pub fn rest_hint(headers: &reqwest::header::HeaderMap, body: &str) -> Duration {
    let mut hint: Option<Duration> = None;
    let mut consider = |value: Option<Duration>| {
        if let Some(value) = value.filter(|v| !v.is_zero()) {
            hint = Some(hint.map_or(value, |h| h.max(value)));
        }
    };
    if let Some(value) = headers.get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()) {
        consider(value.trim().parse::<f64>().ok().filter(|s| s.is_finite() && *s >= 0.0).map(Duration::from_secs_f64));
    }
    for name in [
        "x-ratelimit-reset-requests",
        "x-ratelimit-reset-tokens",
        "x-ratelimit-reset-audio-seconds",
        "x-ratelimit-reset",
    ] {
        if let Some(value) = headers.get(name).and_then(|v| v.to_str().ok()) {
            consider(parse_span(value));
        }
    }
    let lower = body.to_ascii_lowercase();
    if let Some(at) = lower.find("try again in ") {
        let rest = &lower[at + "try again in ".len()..];
        let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.')).unwrap_or(rest.len());
        // The span usually ends a sentence ("try again in 1m30s."): drop that full stop.
        consider(parse_span(rest[..end].trim_end_matches('.')));
    }
    let daily = ["per day", "(rpd)", "(tpd)", "(asd)", "daily", "quota", "insufficient_quota", "billing"]
        .iter()
        .any(|needle| lower.contains(needle));
    match hint {
        Some(value) => value,
        None if daily => DAILY_REST,
        None => DEFAULT_REST,
    }
}

/// Parses "7m12.5s", "1h2m", "15.2s", "350ms" or a bare number of seconds.
pub fn parse_span(text: &str) -> Option<Duration> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(seconds) = text.parse::<f64>() {
        return (seconds.is_finite() && seconds >= 0.0).then(|| Duration::from_secs_f64(seconds));
    }
    let mut total = 0f64;
    let mut number = String::new();
    let mut chars = text.chars().peekable();
    let mut any = false;
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() || c == '.' {
            number.push(c);
            continue;
        }
        let value: f64 = number.parse().ok()?;
        number.clear();
        let unit = match c {
            'h' => 3600.0,
            'm' if chars.peek() == Some(&'s') => {
                chars.next();
                0.001
            }
            'm' => 60.0,
            's' => 1.0,
            _ => return None,
        };
        total += value * unit;
        any = true;
    }
    if !number.is_empty() {
        return None;
    }
    (any && total.is_finite()).then(|| Duration::from_secs_f64(total))
}

fn account(profile_id: &str, slot: u8) -> Result<String, String> {
    crate::stt_providers::validate_profile_id(profile_id)?;
    let base = crate::stt_providers::keyring_account_for(profile_id);
    Ok(if slot <= 1 { base } else { format!("{base}#{slot}") })
}

fn extra_cache() -> &'static Mutex<HashMap<String, Option<String>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn entry(profile_id: &str, slot: u8) -> Result<keyring::Entry, String> {
    keyring::Entry::new(crate::stt_providers::KEYRING_SERVICE, &account(profile_id, slot)?)
        .map_err(|_| "No se pudo abrir el almacen seguro de credenciales del sistema".into())
}

fn read_slot(profile_id: &str, slot: u8) -> Option<String> {
    if slot <= 1 {
        return crate::stt_providers::read_key(profile_id).ok().filter(|k| !k.trim().is_empty());
    }
    let name = account(profile_id, slot).ok()?;
    if let Some(cached) = extra_cache().lock().ok().and_then(|c| c.get(&name).cloned()) {
        return cached;
    }
    let value = entry(profile_id, slot)
        .ok()
        .and_then(|e| e.get_password().ok())
        .filter(|k| !k.trim().is_empty());
    if let Ok(mut cache) = extra_cache().lock() {
        cache.insert(name, value.clone());
    }
    value
}

/// Every stored key of a profile, by slot.
pub fn keys(profile_id: &str) -> Vec<(u8, String)> {
    (1..=MAX_KEYS).filter_map(|slot| read_slot(profile_id, slot).map(|k| (slot, k))).collect()
}

/// The keys to try for one request: the rested ones last, soonest-free first.
/// Each entry says whether it is resting right now.
pub fn rotation(profile_id: &str) -> Vec<(u8, String, Option<SystemTime>)> {
    let mut ready = Vec::new();
    let mut resting = Vec::new();
    for (slot, key) in keys(profile_id) {
        match rest_of(&key) {
            Some(rest) => resting.push((slot, key, Some(rest.until))),
            None => ready.push((slot, key, None)),
        }
    }
    resting.sort_by_key(|(_, _, until)| *until);
    ready.extend(resting);
    ready
}

pub fn add(profile_id: &str, key: &str) -> Result<u8, String> {
    let trimmed = key.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 || trimmed.chars().any(char::is_whitespace) {
        return Err("La clave API no es valida".into());
    }
    let existing = keys(profile_id);
    if existing.iter().any(|(_, k)| k == trimmed) {
        return Err("Esa clave ya está cargada".into());
    }
    let slot = (1..=MAX_KEYS)
        .find(|slot| !existing.iter().any(|(s, _)| s == slot))
        .ok_or_else(|| format!("Podés cargar hasta {MAX_KEYS} claves por proveedor"))?;
    if slot == 1 {
        crate::stt_providers::save_key(profile_id, trimmed)?;
    } else {
        entry(profile_id, slot)?
            .set_password(trimmed)
            .map_err(|_| "El sistema no pudo guardar la credencial de forma segura".to_owned())?;
        if let Ok(mut cache) = extra_cache().lock() {
            cache.insert(account(profile_id, slot)?, Some(trimmed.to_owned()));
        }
    }
    Ok(slot)
}

pub fn remove(profile_id: &str, slot: u8) -> Result<(), String> {
    if !(1..=MAX_KEYS).contains(&slot) {
        return Err("Clave inexistente".into());
    }
    if let Some(key) = read_slot(profile_id, slot) {
        clear_rest(&key);
    }
    if slot == 1 {
        crate::stt_providers::delete_key(profile_id)?;
        // Keep the first slot filled so single-key code paths keep working.
        if let Some((extra, key)) = keys(profile_id).into_iter().find(|(s, _)| *s > 1) {
            crate::stt_providers::save_key(profile_id, &key)?;
            remove_extra(profile_id, extra)?;
        }
        return Ok(());
    }
    remove_extra(profile_id, slot)
}

fn remove_extra(profile_id: &str, slot: u8) -> Result<(), String> {
    match entry(profile_id, slot)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => {}
        Err(_) => return Err("No se pudo eliminar la credencial del sistema".into()),
    }
    if let Ok(mut cache) = extra_cache().lock() {
        cache.insert(account(profile_id, slot)?, None);
    }
    Ok(())
}

/// Removes every extra key of a deleted profile.
pub fn remove_all_extra(profile_id: &str) {
    for slot in 2..=MAX_KEYS {
        let _ = remove_extra(profile_id, slot);
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeySlot {
    pub slot: u8,
    /// Only the last four characters, e.g. `••••a1b2`.
    pub hint: String,
    /// Milliseconds since the epoch until which the key rests, if it does.
    pub resting_until: Option<u64>,
    pub reason: Option<RestReason>,
}

pub fn status(profile_id: &str) -> Vec<KeySlot> {
    keys(profile_id)
        .into_iter()
        .map(|(slot, key)| {
            let tail: String = key.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
            let rest = rest_of(&key);
            KeySlot {
                slot,
                hint: format!("••••{tail}"),
                resting_until: rest.and_then(|r| r.until.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64),
                reason: rest.map(|r| r.reason),
            }
        })
        .collect()
}

/// A failed request worth retrying with another key of the same provider.
pub fn should_rotate(status: u16) -> Option<RestReason> {
    match status {
        429 => Some(RestReason::RateLimited),
        401 | 403 => Some(RestReason::Rejected),
        _ => None,
    }
}

pub fn rest_for(reason: RestReason, hint: Duration) -> Duration {
    match reason {
        RestReason::RateLimited => hint,
        RestReason::Rejected => REJECTED_REST,
    }
}

/// "hasta las 14:05" for an error that says when the first key frees up.
pub fn until_label(until: SystemTime) -> String {
    let left = until.duration_since(SystemTime::now()).unwrap_or_default().as_secs();
    if left < 90 {
        format!("en {} s", left.max(1))
    } else if left < 90 * 60 {
        format!("en {} min", left.div_ceil(60))
    } else {
        format!("en {} h", left.div_ceil(3600))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_from_providers_parse() {
        assert_eq!(parse_span("7m12.5s"), Some(Duration::from_secs_f64(432.5)));
        assert_eq!(parse_span("15.2s"), Some(Duration::from_secs_f64(15.2)));
        assert_eq!(parse_span("1h2m"), Some(Duration::from_secs(3720)));
        assert_eq!(parse_span("350ms"), Some(Duration::from_millis(350)));
        assert_eq!(parse_span("42"), Some(Duration::from_secs(42)));
        assert_eq!(parse_span("soon"), None);
        assert_eq!(parse_span(""), None);
    }

    #[test]
    fn groq_body_and_headers_give_the_longest_wait() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::RETRY_AFTER, "20".parse().unwrap());
        let body = r#"{"error":{"message":"Rate limit reached for model `whisper-large-v3-turbo` on seconds of audio per hour (ASPH): Limit 7200, Used 7190. Please try again in 1m30s. Need more tokens?"}}"#;
        assert_eq!(rest_hint(&headers, body), Duration::from_secs(90));
        let empty = reqwest::header::HeaderMap::new();
        assert_eq!(rest_hint(&empty, "{}"), DEFAULT_REST);
        assert_eq!(rest_hint(&empty, "requests per day (RPD) exceeded"), DAILY_REST);
    }

    #[test]
    fn rested_keys_go_last_and_come_back() {
        let key = "synthetic-rotation-key-for-tests";
        rest(key, Duration::from_secs(30), RestReason::RateLimited);
        assert!(rest_of(key).is_some());
        clear_rest(key);
        assert!(rest_of(key).is_none());
        rest(key, Duration::ZERO, RestReason::RateLimited);
        assert!(rest_of(key).is_none(), "an elapsed rest is forgotten");
        assert_eq!(fingerprint(key).len(), 16);
        assert_ne!(fingerprint(key), fingerprint("another-key"));
    }
}
