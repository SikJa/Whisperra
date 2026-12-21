use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

pub struct Store(pub Mutex<Connection>);

static HOTKEY_CONFIG_GENERATION: AtomicU64 = AtomicU64::new(1);

pub fn hotkey_config_generation() -> u64 {
    HOTKEY_CONFIG_GENERATION.load(Ordering::Acquire)
}

fn note_kv_change(key: &str) {
    if matches!(
        key,
        "settings" | "screen_preferences" | "replay_preferences" | "library_settings"
            | crate::dictation_options::KEY
    ) {
        HOTKEY_CONFIG_GENERATION.fetch_add(1, Ordering::Release);
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub model: String,
    pub language: String,
    pub hotkey: String,
    #[serde(default = "legacy_indicator_color")]
    pub color: String,
    pub pattern: String,
    pub placement: String,
    pub auto_copy: bool,
    pub auto_paste: bool,
    pub sound_theme: String,
    pub sounds: bool,
    #[serde(default = "default_sound_volume")]
    pub sound_volume: f64,
    pub recorder_scale: f64,
    pub dictation_artwork: String,
    pub metallic_color: String,
    pub metallic_original: bool,
    /// Colour per dictation folder model (see ARTWORKS); a missing entry keeps its original look.
    pub artwork_colors: std::collections::BTreeMap<String, String>,
    #[serde(default = "legacy_app_theme")]
    pub app_theme: String,
    #[serde(default)]
    pub app_background: String,
    #[serde(default)]
    pub app_background_image: String,
    pub app_background_dim: u8,
    pub trim_silence: bool,
    pub watchdog: bool,
    pub incremental_transcription: bool,
    /// Input device name; empty uses the system default microphone.
    pub microphone: String,
    /// "groq" / "cloud" (remote/custom STT endpoint) or "local" (on-device model).
    pub transcription_engine: String,
    pub local_model: String,
    /// Optional custom directory for local speech models; empty uses `<profile>/models`.
    #[serde(default)]
    pub models_dir: String,
    /// Active remote/custom STT profile ID (defaults to `"groq"`).
    #[serde(default = "default_stt_profile")]
    pub active_stt_profile: String,
    /// User-configured STT profiles (OpenAI-compatible, Deepgram, ElevenLabs, local HTTP).
    #[serde(default)]
    pub stt_profiles: Vec<crate::stt_providers::SttProfile>,
    /// Offline spoken formatting commands ("nuevo párrafo", "nueva línea", "abrir comillas"...).
    #[serde(default)]
    pub spoken_formatting: bool,
    /// Hands-free silence auto-stop threshold in seconds; `0.0` disables auto-stop.
    #[serde(default)]
    pub auto_stop_secs: f32,
    /// Aggressive low-RAM profile: no prewarming, fast WebView/model release.
    #[serde(default)]
    pub low_memory_mode: bool,
    /// Pause-aware chunking for long local dictations; false falls back to fixed windows.
    #[serde(default = "default_true")]
    pub smart_pause_chunking: bool,
    /// Hours to keep raw dictation audio files (`recordings/`); `0` disables auto-delete.
    #[serde(default = "default_audio_retention_hours")]
    pub dictation_audio_retention_hours: u32,
    /// Days to keep transcript text rows in SQLite `history`; `0` keeps forever.
    #[serde(default = "default_text_retention_days")]
    pub dictation_text_retention_days: u32,
    /// Soft disk quota in MB across recordings + screen-recordings + shared packages (`0` = unlimited).
    #[serde(default = "default_storage_quota_mb")]
    pub storage_quota_mb: u32,
}
const BUNDLED_WALLPAPER: &str = "bundled";

fn default_true() -> bool {
    true
}

fn default_sound_volume() -> f64 {
    0.7
}

fn default_audio_retention_hours() -> u32 {
    48
}

fn default_text_retention_days() -> u32 {
    30
}

fn default_storage_quota_mb() -> u32 {
    2048
}

fn default_stt_profile() -> String {
    crate::stt_providers::DEFAULT_GROQ_ID.into()
}

fn legacy_indicator_color() -> String {
    "#9024DC".into()
}

fn legacy_app_theme() -> String {
    "plum".into()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            model: "whisper-large-v3-turbo".into(),
            language: "es".into(),
            hotkey: "Control+Shift+Space".into(),
            color: "#000000".into(),
            pattern: "wave".into(),
            placement: "right".into(),
            auto_copy: true,
            auto_paste: true,
            sound_theme: "cristal".into(),
            sounds: true,
            sound_volume: default_sound_volume(),
            recorder_scale: 0.85,
            dictation_artwork: "original".into(),
            metallic_color: "#ffffff".into(),
            metallic_original: true,
            artwork_colors: Default::default(),
            app_theme: "graphite".into(),
            app_background: "#000000".into(),
            app_background_image: BUNDLED_WALLPAPER.into(),
            app_background_dim: 74,
            trim_silence: true,
            watchdog: true,
            incremental_transcription: true,
            microphone: String::new(),
            transcription_engine: "groq".into(),
            local_model: "parakeet-v3".into(),
            models_dir: String::new(),
            active_stt_profile: default_stt_profile(),
            stt_profiles: Vec::new(),
            spoken_formatting: false,
            auto_stop_secs: 0.0,
            low_memory_mode: false,
            smart_pause_chunking: true,
            dictation_audio_retention_hours: default_audio_retention_hours(),
            dictation_text_retention_days: default_text_retention_days(),
            storage_quota_mb: default_storage_quota_mb(),
        }
    }
}
/// Dictation folder models; mirrors artworkModels in artwork-models.ts.
pub const ARTWORKS: [&str; 4] = ["original", "metallic", "realistic", "pill"];
impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        if !self.app_background.is_empty() && (self.app_background.len()!=7 || !self.app_background.starts_with('#') || !self.app_background[1..].bytes().all(|b|b.is_ascii_hexdigit())) {return Err("Color de fondo inválido".into());}
        if (!self.app_background_image.is_empty()
            && self.app_background_image != BUNDLED_WALLPAPER
            && uuid::Uuid::parse_str(&self.app_background_image).is_err())
            || !(70..=92).contains(&self.app_background_dim)
        {
            return Err("Fondo de imagen inválido".into());
        }
        if !["plum","graphite","navy","forest","slate","sand"].contains(&self.app_theme.as_str()) {
            return Err("Tema de aplicación no admitido".into());
        }
        if !ARTWORKS.contains(&self.dictation_artwork.as_str()) {
            return Err("Indicador de dictado no admitido".into());
        }
        for (artwork, color) in &self.artwork_colors {
            if !ARTWORKS.contains(&artwork.as_str()) || color.len()!=7 || !color.starts_with('#') || !color[1..].bytes().all(|b|b.is_ascii_hexdigit()) {
                return Err("Color de carpeta inválido".into());
            }
        }
        if self.metallic_color.len()!=7 || !self.metallic_color.starts_with('#') || !self.metallic_color[1..].bytes().all(|b|b.is_ascii_hexdigit()) {
            return Err("Color de carpeta metálica inválido".into());
        }
        if ![
            "pop", "marimba", "cristal", "gota", "madera", "seda", "pulso", "orbita", "tecla",
            "destello",
        ]
        .contains(&self.sound_theme.as_str())
            || !self.sound_volume.is_finite()
            || !(0.0..=1.0).contains(&self.sound_volume)
            || !self.recorder_scale.is_finite()
            || !(0.6..=1.25).contains(&self.recorder_scale)
        {
            return Err("Sonido o tamano no valido".into());
        }
        if !["whisper-large-v3-turbo", "whisper-large-v3"].contains(&self.model.as_str()) {
            return Err("Modelo no admitido".into());
        }
        if !["groq", "cloud", "local"].contains(&self.transcription_engine.as_str())
            || !crate::local_asr::is_known_model(&self.local_model)
        {
            return Err("Motor de transcripción no admitido".into());
        }
        crate::local_models_custom::validate_models_dir_setting(&self.models_dir)?;
        crate::stt_providers::validate_profiles(&self.stt_profiles, &self.active_stt_profile)?;
        if !self.auto_stop_secs.is_finite()
            || (self.auto_stop_secs != 0.0 && !(0.8..=15.0).contains(&self.auto_stop_secs))
        {
            return Err("El tiempo de corte automático por silencio debe ser 0 o estar entre 0,8 y 15 segundos".into());
        }
        if self.dictation_audio_retention_hours > 8760 {
            return Err("La retención de audios debe estar entre 0 y 8760 horas".into());
        }
        if self.dictation_text_retention_days > 3650 {
            return Err("La retención del historial de texto debe estar entre 0 y 3650 días".into());
        }
        if self.storage_quota_mb != 0 && !(256..=102_400).contains(&self.storage_quota_mb) {
            return Err("El límite de espacio en disco debe ser 0 (sin límite) o estar entre 256 MB y 100 GB".into());
        }
        if !["es", "en", "pt", "auto"].contains(&self.language.as_str()) {
            return Err("Idioma no admitido".into());
        }
        if self.color.len() != 7
            || !self.color.starts_with('#')
            || !self.color[1..].bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Color HEX invalido".into());
        }
        if !["wave", "stairs"].contains(&self.pattern.as_str())
            || !["left", "right", "top", "bottom"].contains(&self.placement.as_str())
        {
            return Err("Apariencia no admitida".into());
        }
        if self.microphone.len() > 300 {
            return Err("Micrófono no válido".into());
        }
        if self.hotkey.trim().is_empty() || self.hotkey.len() > 80 {
            return Err("Atajo invalido".into());
        }
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Rule {
    pub id: String,
    pub source: String,
    pub target: String,
    pub enabled: bool,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Transcript {
    pub id: String,
    pub timestamp: String,
    pub text: String,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub settings: Settings,
    pub rules: Vec<Rule>,
    pub history: Vec<Transcript>,
    pub key_configured: bool,
    pub logs: Vec<String>,
    pub native: bool,
}

impl Store {
    pub fn replace_rules(&self, rules: &[Rule], expected: &[Rule]) -> Result<(), String> {
        let mut conn = self.0.lock().map_err(|_| "Base de datos ocupada")?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let old: Option<String> = match tx.query_row("SELECT value FROM kv WHERE key='rules'", [], |r| r.get(0)) {
            Ok(value) => Some(value),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(error) => return Err(error.to_string()),
        };
        let current: Vec<Rule> = match old.as_deref() {
            Some(value) => serde_json::from_str(value).map_err(|e| e.to_string())?,
            None => Vec::new(),
        };
        if current != expected {
            return Err("El diccionario cambio desde que abriste esta pantalla. Se actualizaron las reglas; revisa y volve a guardar.".into());
        }
        if let Some(old) = old {
            tx.execute("INSERT INTO kv VALUES('rules_previous',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [old]).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string(rules).map_err(|e| e.to_string())?;
        tx.execute("INSERT INTO kv VALUES('rules',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [json]).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }
    pub fn update_transcript(&self, id: &str, text: &str) -> Result<(), String> {
        if text.trim().is_empty() || text.len() > 1_000_000 {
            return Err("El texto esta vacio o es demasiado largo".into());
        }
        let changed = self
            .0
            .lock()
            .map_err(|_| "Base de datos ocupada")?
            .execute("UPDATE history SET text=?1 WHERE id=?2", params![text, id])
            .map_err(|e| e.to_string())?;
        if changed != 1 {
            return Err("La transcripcion ya no esta disponible".into());
        }
        Ok(())
    }
    pub fn append_once(&self, id: &str, text: &str) -> Result<(), String> {
        self.0
            .lock()
            .map_err(|_| "Base de datos ocupada")?
            .execute(
                "INSERT OR IGNORE INTO history VALUES(?1,?2,?3)",
                params![id, chrono::Utc::now().to_rfc3339(), text],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    pub fn open(path: &Path) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(|e| e.to_string())?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
            CREATE TABLE IF NOT EXISTS kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS history(id TEXT PRIMARY KEY, timestamp TEXT NOT NULL, text TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS imports(path TEXT PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS events(id INTEGER PRIMARY KEY, message TEXT NOT NULL);").map_err(|e| e.to_string())?;
        let store = Self(Mutex::new(conn));
        store.prune_events()?;
        Ok(store)
    }
    // Only the latest 100 events are shown; without a bound the diagnostic log
    // grows for as long as the profile exists.
    pub fn prune_events(&self) -> Result<(), String> {
        self.0
            .lock()
            .map_err(|_| "Base de datos ocupada")?
            .execute("DELETE FROM events WHERE id <= (SELECT MAX(id) FROM events) - 2000", [])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    pub fn get<T: serde::de::DeserializeOwned + Default>(&self, key: &str) -> Result<T, String> {
        let conn = self.0.lock().map_err(|_| "Base de datos ocupada")?;
        match conn.query_row("SELECT value FROM kv WHERE key=?1", [key], |r| {
            r.get::<_, String>(0)
        }) {
            Ok(value) => serde_json::from_str(&value).map_err(|e| e.to_string()),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(T::default()),
            Err(e) => Err(e.to_string()),
        }
    }
    pub fn put<T: Serialize>(&self, key: &str, value: &T) -> Result<(), String> {
        let json = serde_json::to_string(value).map_err(|e| e.to_string())?;
        self.0
            .lock()
            .map_err(|_| "Base de datos ocupada")?
            .execute(
                "INSERT INTO kv VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key, json],
            )
            .map_err(|e| e.to_string())?;
        note_kv_change(key);
        Ok(())
    }
    pub fn put_many(&self, values: &[(&str, serde_json::Value)]) -> Result<(), String> {
        let mut conn = self.0.lock().map_err(|_| "Base de datos ocupada")?;
        let transaction = conn.transaction().map_err(|e| e.to_string())?;
        for (key, value) in values {
            transaction.execute(
                "INSERT INTO kv VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key, value.to_string()],
            ).map_err(|e| e.to_string())?;
        }
        transaction.commit().map_err(|e| e.to_string())?;
        for (key, _) in values {
            note_kv_change(key);
        }
        Ok(())
    }
    pub fn shrink_memory(&self) {
        if let Ok(conn) = self.0.try_lock() {
            let _ = conn.execute_batch("PRAGMA shrink_memory; PRAGMA wal_checkpoint(PASSIVE);");
        }
    }
    pub fn history(&self) -> Result<Vec<Transcript>, String> {
        let conn = self.0.lock().map_err(|_| "Base de datos ocupada")?;
        let mut stmt = conn
            .prepare("SELECT id,timestamp,text FROM history ORDER BY timestamp DESC LIMIT 2000")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Transcript {
                    id: r.get(0)?,
                    timestamp: r.get(1)?,
                    text: r.get(2)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }
    /// Text of the most recent transcript, without loading the whole history.
    pub fn last_transcript(&self) -> Result<Option<String>, String> {
        let conn = self.0.lock().map_err(|_| "Base de datos ocupada")?;
        match conn.query_row(
            "SELECT text FROM history ORDER BY timestamp DESC LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        ) {
            Ok(text) => Ok(Some(text)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    pub fn append(&self, text: &str) -> Result<(), String> {
        self.0
            .lock()
            .map_err(|_| "Base de datos ocupada")?
            .execute(
                "INSERT INTO history VALUES(?1,?2,?3)",
                params![
                    uuid::Uuid::new_v4().to_string(),
                    chrono::Utc::now().to_rfc3339(),
                    text
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    pub fn event(&self, message: &str) -> Result<(), String> {
        self.0
            .lock()
            .map_err(|_| "Base de datos ocupada")?
            .execute(
                "INSERT INTO events(message) VALUES(?1)",
                [format!(
                    "{} {}",
                    chrono::Local::now().format("%H:%M:%S"),
                    message
                )],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    pub fn logs(&self) -> Result<Vec<String>, String> {
        let conn = self.0.lock().map_err(|_| "Base de datos ocupada")?;
        let mut stmt = conn
            .prepare("SELECT message FROM events ORDER BY id DESC LIMIT 100")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_dictionary_cannot_replace_restored_rules_and_changes_survive_reopen() {
        let path = std::env::temp_dir().join(format!("whispera-dictionary-{}.sqlite", uuid::Uuid::new_v4()));
        let old = vec![Rule { id: "existing".into(), source: "wispara".into(), target: "Whispera".into(), enabled: true }];
        {
            let store = Store::open(&path).unwrap();
            store.put("rules", &old).unwrap();
            let new = vec![Rule { id: "new".into(), source: "groc".into(), target: "Groq".into(), enabled: true }];
            assert!(store.replace_rules(&new, &[]).is_err());
            assert_eq!(store.get::<Vec<Rule>>("rules").unwrap().len(), 1);
            let mut merged = old.clone(); merged.extend(new);
            store.replace_rules(&merged, &old).unwrap();
            assert_eq!(store.get::<Vec<Rule>>("rules_previous").unwrap().len(), 1);
        }
        {
            let store = Store::open(&path).unwrap();
            assert_eq!(store.get::<Vec<Rule>>("rules").unwrap().len(), 2);
            assert!(store.replace_rules(&[], &old).is_err());
            assert_eq!(store.get::<Vec<Rule>>("rules").unwrap().len(), 2);
        }
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn editing_history_preserves_other_transcripts_and_timestamp() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        store.append_once("first", "Original").unwrap();
        store.append_once("second", "Otro").unwrap();
        let timestamp = store
            .history()
            .unwrap()
            .into_iter()
            .find(|v| v.id == "first")
            .unwrap()
            .timestamp;
        store.update_transcript("first", "Corregido").unwrap();
        let entries = store.history().unwrap();
        assert_eq!(entries.len(), 2);
        let first = entries.iter().find(|v| v.id == "first").unwrap();
        assert_eq!(first.text, "Corregido");
        assert_eq!(first.timestamp, timestamp);
        assert_eq!(
            entries.iter().find(|v| v.id == "second").unwrap().text,
            "Otro"
        );
        assert!(store.update_transcript("missing", "Texto").is_err());
        assert!(store.update_transcript("first", " ").is_err());
    }
    #[test]
    fn diagnostic_events_stay_bounded_and_keep_the_latest() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        for i in 0..2500 { store.event(&format!("evento {i}")).unwrap(); }
        store.prune_events().unwrap();
        let count: i64 = store.0.lock().unwrap().query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 2000);
        assert!(store.logs().unwrap()[0].ends_with("evento 2499"));
    }
    #[test]
    fn defaults_valid() {
        assert!(Settings::default().validate().is_ok());
    }
    #[test]
    fn fresh_appearance_defaults_and_existing_choices_are_distinct() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let mut fresh: Settings = store.get("settings").unwrap();
        assert_eq!(fresh.app_theme, "graphite");
        assert_eq!(fresh.app_background, "#000000");
        assert_eq!(fresh.color, "#000000");
        assert_eq!(fresh.app_background_image, BUNDLED_WALLPAPER);
        assert_eq!(fresh.app_background_dim, 74);

        fresh.app_background_image.clear();
        store.put("settings", &fresh).unwrap();
        assert!(store.get::<Settings>("settings").unwrap().app_background_image.is_empty());

        let legacy: Settings = serde_json::from_str(r##"{"appTheme":"navy","appBackground":"#abc123"}"##).unwrap();
        assert_eq!(legacy.app_theme, "navy");
        assert_eq!(legacy.app_background, "#abc123");
        assert_eq!(legacy.color, "#9024DC");
        assert!(legacy.app_background_image.is_empty());

        fresh.app_background_image = "../wallpaper.webp".into();
        assert!(fresh.validate().is_err());
    }
    #[test]
    fn app_themes_validate_migrate_and_persist_without_resetting_preferences() {
        let old:Settings=serde_json::from_str(r##"{"color":"#123456","autoPaste":false}"##).unwrap();
        assert_eq!(old.app_theme,"plum");
        assert_eq!(old.app_background,"");
        let store=Store::open(Path::new(":memory:")).unwrap();
        for theme in ["plum","graphite","navy","forest","slate","sand"] {
            let mut settings=old.clone();settings.app_theme=theme.into();settings.app_background="#708090".into();settings.validate().unwrap();
            store.put("settings",&settings).unwrap();let saved:Settings=store.get("settings").unwrap();
            assert_eq!(saved.app_theme,theme);assert_eq!(saved.color,"#123456");assert!(!saved.auto_paste);
            assert_eq!(saved.app_background,"#708090");
        }
        let mut bad=old.clone();bad.app_theme="#ff00ff".into();assert!(bad.validate().is_err());
        for color in ["red","#fff","#gggggg","url(test)","#000000;"] {let mut bad=old.clone();bad.app_background=color.into();assert!(bad.validate().is_err());}
    }
    #[test]
    fn malformed_color_rejected() {
        let mut s = Settings::default();
        s.color = "#nope!!".into();
        assert!(s.validate().is_err());
    }
    #[test]
    fn settings_roundtrip() {
        let s = Store::open(Path::new(":memory:")).unwrap();
        let mut cfg = Settings::default();
        cfg.color = "#FF0000".into();
        s.put("settings", &cfg).unwrap();
        assert_eq!(s.get::<Settings>("settings").unwrap().color, "#FF0000");
    }
    #[test]
    fn history_roundtrip() {
        let s = Store::open(Path::new(":memory:")).unwrap();
        s.append("Texto de prueba").unwrap();
        assert_eq!(s.history().unwrap()[0].text, "Texto de prueba");
    }
    #[test]
    fn shrink_memory_and_hotkey_generation_tracking() {
        let s = Store::open(Path::new(":memory:")).unwrap();
        let before = hotkey_config_generation();
        s.put("unrelated", &true).unwrap();
        assert_eq!(hotkey_config_generation(), before);
        s.put("settings", &Settings::default()).unwrap();
        assert!(hotkey_config_generation() > before);
        s.shrink_memory();
    }
}
