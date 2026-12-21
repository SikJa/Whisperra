//! Sensitive clipboard content detection and masking.
//!
//! Detects API keys, private keys, JWTs, database URLs with passwords, `.env`
//! secret assignments, and high-entropy standalone passwords so Whispera's
//! clipboard history can automatically censor (or skip) them without false
//! positives on normal prose, URLs, or code snippets.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretKind {
    ApiKey,
    PrivateKey,
    Jwt,
    ConnectionUrl,
    EnvSecret,
    Password,
}

impl SecretKind {
    pub fn label_es(self) -> &'static str {
        match self {
            Self::ApiKey => "Clave API",
            Self::PrivateKey => "Clave privada",
            Self::Jwt => "Token JWT",
            Self::ConnectionUrl => "URL con credenciales",
            Self::EnvSecret => "Secreto (.env)",
            Self::Password => "Contraseña",
        }
    }
}

const KNOWN_KEY_PREFIXES: &[&str] = &[
    "gsk_",
    "sk-proj-",
    "sk-ant-",
    "sk-live-",
    "sk_live_",
    "sk_test_",
    "rk_live_",
    "whsec_",
    "AIza",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "AKIA",
    "ASIA",
    "SG.",
    "hf_",
    "npm_",
    "pypi-",
    "sq0atp-",
    "sq0csp-",
    "dg_",
    "sk-or-v1-",
    "xapp-",
    "xoxe-",
    "ya29.",
    "shpat_",
    "shpss_",
    "dop_v1_",
    "glsa_",
    "nvapi-",
    "pplx-",
    "r8_",
];

fn has_known_prefix(token: &str) -> bool {
    if let Some(rest) = token.strip_prefix("sk-") {
        return rest.len() >= 20 && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    }
    KNOWN_KEY_PREFIXES
        .iter()
        .any(|prefix| token.starts_with(prefix) && token.len() >= prefix.len() + 12)
}

fn is_jwt(token: &str) -> bool {
    if !token.starts_with("eyJ") || token.len() < 40 || token.contains(char::is_whitespace) {
        return false;
    }
    let parts: Vec<&str> = token.split('.').collect();
    parts.len() == 3
        && parts[0].len() >= 10
        && parts[1].len() >= 10
        && parts[2].len() >= 10
        && parts.iter().all(|p| {
            p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

/// Telegram bot token: `123456789:AA…` (numeric bot id, a colon and a 35-char secret).
fn is_bot_token(token: &str) -> bool {
    let Some((id, secret)) = token.split_once(':') else { return false; };
    (8..=12).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_digit())
        && secret.len() >= 30
        && secret.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
/// Three base64url segments like a Discord bot token (`<id>.<time>.<hmac>`), not a JWT
/// (those start with `eyJ`) and not a dotted name (each segment is long and mixed).
fn is_dotted_token(token: &str) -> bool {
    let parts: Vec<&str> = token.split('.').collect();
    let base64url = |p: &str| p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    parts.len() == 3
        && parts[0].len() >= 20
        && parts[1].len() >= 6
        && parts[2].len() >= 25
        && parts.iter().all(|p| base64url(*p))
        && parts.iter().any(|p| p.bytes().any(|b| b.is_ascii_digit()))
        && parts.iter().any(|p| p.bytes().any(|b| b.is_ascii_uppercase()))
}
fn has_private_key_block(text: &str) -> bool {
    text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----")
}

fn is_credential_url(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.contains(char::is_whitespace) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let schemes = [
        "postgres://",
        "postgresql://",
        "mysql://",
        "mariadb://",
        "mongodb://",
        "mongodb+srv://",
        "redis://",
        "rediss://",
        "amqp://",
        "amqps://",
        "https://",
        "http://",
    ];
    let Some(scheme) = schemes.iter().find(|s| lower.starts_with(**s)) else {
        return false;
    };
    let rest = &trimmed[scheme.len()..];
    let authority = rest.split('/').next().unwrap_or("");
    let Some((userinfo, host)) = authority.rsplit_once('@') else {
        return false;
    };
    let Some((user, pass)) = userinfo.split_once(':') else {
        return false;
    };
    !user.is_empty() && pass.len() >= 4 && !host.is_empty()
}

fn has_env_secret_assignment(text: &str) -> bool {
    let mut checked = 0usize;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        checked += 1;
        if checked > 40 {
            break;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim();
        let Some((raw_key, raw_val)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        if key.is_empty()
            || key.len() > 64
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            continue;
        }
        let upper = key.to_ascii_uppercase();
        let sensitive_name = [
            "PASSWORD",
            "PASSWD",
            "SECRET",
            "API_KEY",
            "APIKEY",
            "ACCESS_KEY",
            "PRIVATE_KEY",
            "AUTH_TOKEN",
            "ACCESS_TOKEN",
            "REFRESH_TOKEN",
            "CLIENT_SECRET",
            "DATABASE_URL",
        ]
        .iter()
        .any(|needle| upper == *needle || upper.ends_with(&format!("_{needle}")));
        if !sensitive_name {
            continue;
        }
        let val = raw_val
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .trim();
        if val.len() >= 8
            && !val.starts_with('$')
            && !matches!(
                val.to_ascii_lowercase().as_str(),
                "changeme" | "placeholder" | "example" | "your_api_key" | "your-api-key" | "xxxxxxxx"
            )
        {
            return true;
        }
    }
    false
}

fn shannon_entropy(s: &str) -> f64 {
    let mut counts = [0u32; 128];
    let mut len = 0u32;
    for b in s.bytes() {
        if b < 128 {
            counts[b as usize] += 1;
            len += 1;
        }
    }
    if len == 0 {
        return 0.0;
    }
    let total = f64::from(len);
    counts
        .iter()
        .filter(|&&c| c > 0)
        .map(|&c| {
            let p = f64::from(c) / total;
            -p * p.log2()
        })
        .sum()
}

fn looks_like_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

fn is_probable_password(trimmed: &str) -> bool {
    if trimmed.len() < 10
        || trimmed.len() > 128
        || trimmed.contains(char::is_whitespace)
        || !trimmed.is_ascii()
    {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://")
        || trimmed.contains('\\')
        || trimmed.contains("://")
        || looks_like_uuid(trimmed)
    {
        return false;
    }
    // File paths, package imports, config KEY=VALUE lines, or domain-like identifiers are not passwords.
    if trimmed.starts_with('/')
        || trimmed.starts_with("./")
        || trimmed.contains(".com")
        || trimmed
            .split_once('=')
            .is_some_and(|(k, _)| !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    {
        return false;
    }
    let upper_count = trimmed.bytes().filter(|b| b.is_ascii_uppercase()).count();
    let lower_count = trimmed.bytes().filter(|b| b.is_ascii_lowercase()).count();
    let digit_count = trimmed.bytes().filter(|b| b.is_ascii_digit()).count();
    let has_symbol = trimmed
        .bytes()
        .any(|b| b.is_ascii_punctuation() && !matches!(b, b'.' | b'/' | b'-' | b'_'));
    let classes = usize::from(upper_count > 0)
        + usize::from(lower_count > 0)
        + usize::from(digit_count > 0)
        + usize::from(has_symbol);
    let digit_transitions = trimmed
        .as_bytes()
        .windows(2)
        .filter(|w| w[0].is_ascii_digit() != w[1].is_ascii_digit())
        .count();
    // Require either a special symbol + 2 other classes, OR a long (>=16) mixed
    // alphanumeric secret with multiple interleaved digits (so CamelCase identifiers
    // like `WhisperaDesktopV2` or `ReleaseBuild2026` never trigger false positives).
    let strong_mix = (has_symbol && classes >= 3)
        || (classes >= 3 && trimmed.len() >= 16 && digit_count >= 3 && digit_transitions >= 3);
    // Shorter passwords count only with every character class present.
    if trimmed.len() < 12 {
        return trimmed.len() >= 10 && has_symbol && classes == 4 && shannon_entropy(trimmed) >= 3.0;
    }
    strong_mix && shannon_entropy(trimmed) >= 3.45
}

/// Inspects clipboard text and returns `Some(SecretKind)` when it looks like a
/// secret/credential that should be censored or skipped.
pub fn detect(text: &str) -> Option<SecretKind> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > 65_536 {
        return None;
    }
    if has_private_key_block(trimmed) {
        return Some(SecretKind::PrivateKey);
    }
    let header = ["Authorization:", "authorization:", "X-API-Key:", "x-api-key:"]
        .iter()
        .find_map(|name| trimmed.strip_prefix(name))
        .map(str::trim);
    let value = header.unwrap_or(trimmed);
    let candidate = ["Bearer ", "bearer ", "Token ", "token "]
        .iter()
        .find_map(|scheme| value.strip_prefix(scheme))
        .unwrap_or(value)
        .trim();
    if !candidate.contains(char::is_whitespace) {
        if has_known_prefix(candidate) || is_bot_token(candidate) || (!candidate.starts_with("eyJ") && is_dotted_token(candidate)) {
            return Some(SecretKind::ApiKey);
        }
        if is_jwt(candidate) {
            return Some(SecretKind::Jwt);
        }
    }
    if is_credential_url(trimmed) {
        return Some(SecretKind::ConnectionUrl);
    }
    if has_env_secret_assignment(trimmed) {
        return Some(SecretKind::EnvSecret);
    }
    if is_probable_password(trimmed) {
        return Some(SecretKind::Password);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_api_keys_jwts_private_keys_urls_env_and_passwords() {
        assert_eq!(detect(concat!("gsk_", "1234567890abcdefghijklmnop")), Some(SecretKind::ApiKey));
        assert_eq!(detect("sk-proj-abcdef1234567890abcdef1234"), Some(SecretKind::ApiKey));
        assert_eq!(detect("sk-ant-api03-abcdef1234567890abcdef"), Some(SecretKind::ApiKey));
        assert_eq!(detect(concat!("Bearer ghp_", "1234567890abcdefghijklmnop")), Some(SecretKind::ApiKey));
        assert_eq!(
            detect("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U"),
            Some(SecretKind::Jwt)
        );
        assert_eq!(
            detect(concat!("-----BEGIN OPENSSH ", "PRIVATE KEY-----\nabc\n-----END OPENSSH ", "PRIVATE KEY-----")),
            Some(SecretKind::PrivateKey)
        );
        assert_eq!(
            detect("postgres://admin:S3cur3P@ss@db.example.com:5432/prod"),
            Some(SecretKind::ConnectionUrl)
        );
        assert_eq!(
            detect("OPENAI_API_KEY=my_real_secret_value_9988"),
            Some(SecretKind::EnvSecret)
        );
        assert_eq!(detect("Tr0ub4dor&3!xK9#pQ"), Some(SecretKind::Password));
        assert_eq!(detect("k8M2pQ9xR4vL7nZ1"), Some(SecretKind::Password));
    }

    #[test]
    fn ignores_normal_prose_urls_paths_uuids_and_code() {
        assert_eq!(detect("Hola mundo, como estas hoy?"), None);
        assert_eq!(detect("https://github.com/SikJa/Whispera"), None);
        assert_eq!(detect("C:\\Users\\CHAMP\\Documents\\nota.txt"), None);
        assert_eq!(detect("01234567-89ab-cdef-0123-456789abcdef"), None);
        assert_eq!(detect("WhisperaDesktopV2"), None);
        assert_eq!(detect("ReleaseBuild2026"), None);
        assert_eq!(detect("const count = items.filter(x => x.ok).length;"), None);
        assert_eq!(detect("API_KEY=changeme"), None);
        // Short or dotted ordinary text stays visible.
        assert_eq!(detect("version.1.2"), None);
        assert_eq!(detect("com.example.whispera.desktop"), None);
        assert_eq!(detect("12:30"), None);
        assert_eq!(detect("Precio: $1.234,56"), None);
    }

    #[test]
    fn detects_headers_bot_tokens_and_short_strong_passwords() {
        assert_eq!(detect(concat!("Authorization: Bearer ghp_", "1234567890abcdefghijklmnop")), Some(SecretKind::ApiKey));
        assert_eq!(detect(concat!("sk-or-v1-", "0123456789abcdef0123456789abcdef")), Some(SecretKind::ApiKey));
        assert_eq!(detect(concat!("123456789:", "AAHk4bQx9Lm2Np7Rs5Tu8Vw0Yz3Ab6Cd1Ef")), Some(SecretKind::ApiKey));
        assert_eq!(
            detect(concat!("MTA4NzY1NDMyMTIzNDU2Nzg5", ".", "GxYz9A", ".", "abcDEF123ghiJKL456mnoPQR789stu")),
            Some(SecretKind::ApiKey)
        );
        assert_eq!(detect("P@ssw0rd!Q"), Some(SecretKind::Password));
        assert_eq!(detect("Z9!qL2@xR7"), Some(SecretKind::Password));
    }
}
