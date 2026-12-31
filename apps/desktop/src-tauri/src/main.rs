#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
mod replay;
#[cfg(all(test, windows))]
mod audit_tests;
#[cfg(target_os = "linux")]
mod linux;
mod platform;
mod permissions;
mod replay_audio;
mod encoder_job;
mod video_trim;
mod convert;
mod updates;
mod update_transport;
mod audio;
mod autostop;
mod capture_history;
mod capture_finalize;
mod capture_session;
mod library;
mod clipboard_events;
mod native_drag;
mod library_media;
mod wallpaper;
mod video_transcript;
mod screen_capture;
mod engine;
mod floating_window;
mod gpu_health;
mod groq;
mod key_pool;
mod file_transcribe;
mod local_asr;
mod local_cleanup;
mod local_models_custom;
mod pause_segmenter;
mod stt_providers;
mod cli_stt;
mod video_timing;
mod lossless_upload;
mod image_clipboard;
#[cfg(test)]
mod timestamp_bench;
mod health;
mod lifecycle;
mod memory_guard;
mod incremental;
mod upload_tail;
mod retention;
mod unification;
mod legacy;
mod onboarding;
mod startup;
mod paste;
mod paste_focus;
mod app_identity;
mod clipboard_restore;
mod delivery;
mod dictation_options;
mod video_audio_clock;
mod profile;
mod windows_capture_keys;
mod screen;
mod screen_editor;
mod capture_docks;
mod shortcuts;
mod sounds;
mod storage;
mod system_audio;
mod trace;
mod tray;
use storage::{Rule, Settings, Snapshot, Store};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex, RwLock,
};
use tauri::{Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_global_shortcut::Shortcut;

#[derive(Default, Clone, Copy)]
struct HotkeyCache {
    generation: u64,
    voice: Option<Shortcut>,
    video: Option<Shortcut>,
    image: Option<Shortcut>,
    library: Option<Shortcut>,
    replay: Option<Shortcut>,
    escape: Option<Shortcut>,
    dictation: dictation_options::HotkeyMap,
}

pub(crate) fn sync_hotkeys(app: &tauri::AppHandle) -> HotkeyCache {
    let generation = storage::hotkey_config_generation();
    let store = app.state::<Store>();
    let voice = store
        .get::<Settings>("settings")
        .ok()
        .and_then(|s| shortcuts::parse(&s.hotkey).ok());
    let prefs: screen::Preferences = store.get("screen_preferences").unwrap_or_default();
    let video = shortcuts::parse(&prefs.hotkey).ok();
    let image = shortcuts::parse(&prefs.image_hotkey).ok();
    let library = shortcuts::parse(&library::hotkey(app)).ok();
    let replay = {
        let key = replay::hotkey(app);
        if key.is_empty() {
            None
        } else {
            shortcuts::parse(&key).ok()
        }
    };
    let escape = shortcuts::parse("Escape").ok();
    let dictation = dictation_options::hotkey_map(&store);
    let next = HotkeyCache {
        generation,
        voice,
        video,
        image,
        library,
        replay,
        escape,
        dictation,
    };
    if let Some(lock) = app.try_state::<RwLock<HotkeyCache>>() {
        if let Ok(mut guard) = lock.write() {
            *guard = next;
        }
    }
    windows_capture_keys::sync_routes(app, &configured_hotkeys(&next));
    next
}

pub(crate) fn is_configured_hotkey(app: &tauri::AppHandle, key: Shortcut) -> bool {
    configured_hotkeys(&sync_hotkeys(app)).contains(&key)
}

pub(crate) fn dispatch_shortcut_released(app: &tauri::AppHandle, released: Shortcut) {
    let current_gen = storage::hotkey_config_generation();
    let cached = app
        .try_state::<RwLock<HotkeyCache>>()
        .and_then(|lock| lock.read().ok().map(|g| *g))
        .filter(|c| c.generation == current_gen)
        .unwrap_or_else(|| sync_hotkeys(app));
    if cached.dictation.hold == Some(released) {
        engine::hold_released(app);
    }
}

pub(crate) fn dispatch_shortcut_pressed(
    app: &tauri::AppHandle,
    pressed: Shortcut,
    print_trace_id: Option<u64>,
) {
    let _boost = ThreadBoost::enter();
    let current_gen = storage::hotkey_config_generation();
    let cached = app
        .try_state::<RwLock<HotkeyCache>>()
        .and_then(|lock| lock.read().ok().map(|g| *g))
        .filter(|c| c.generation == current_gen)
        .unwrap_or_else(|| sync_hotkeys(app));
    let extra = cached.dictation;
    let mode = if extra.hold == Some(pressed) {
        Some(dictation_options::TakeMode::Hold)
    } else if extra.send == Some(pressed) {
        Some(dictation_options::TakeMode::Send)
    } else if extra.edit == Some(pressed) {
        Some(dictation_options::TakeMode::Edit)
    } else {
        None
    };
    if let Some(mode) = mode {
        match engine::toggle_dictation_as(app, mode) {
            Ok(true) => {
                let _ = show_recorder(app.clone());
            }
            Ok(false) => {}
            Err(e) => {
                app.state::<engine::Engine>()
                    .recorder
                    .change(|s| s.error = e);
                let _ = show_recorder(app.clone());
            }
        }
        return;
    }
    if extra.paste_last == Some(pressed) {
        delivery::paste_last(app);
        return;
    }
    if extra.copy_last == Some(pressed) {
        if let Err(error) = delivery::copy_last(app) {
            let _ = app.state::<Store>().event(&error);
        }
        return;
    }
    if cached.voice == Some(pressed) {
        match engine::toggle_dictation(app) {
            Ok(true) => {
                let _ = show_recorder(app.clone());
            }
            Ok(false) => {}
            Err(e) => {
                // Show why nothing started instead of failing silently.
                app.state::<engine::Engine>()
                    .recorder
                    .change(|s| s.error = e);
                let _ = show_recorder(app.clone());
            }
        }
        return;
    }
    if cached.escape == Some(pressed)
        && (app.state::<screen::Screen>().busy()
            || app.state::<capture_session::ImageCapture>().screen.busy())
    {
        if let Err(error) = screen::escape(app) {
            screen::report_error(app, error);
        }
        return;
    }
    if cached.image == Some(pressed) {
        let entered = std::time::Instant::now();
        let result = match print_trace_id {
            Some(id) => screen::select_image_with_trace(app, Some(id)),
            None => screen::select_image(app),
        };
        if let Err(error) = result {
            screen::report_image_error(app, error);
        }
        if print_trace_id.is_none()
            && pressed.key == tauri_plugin_global_shortcut::Code::PrintScreen
        {
            let _ = app.state::<Store>().event(&format!(
                "Impr Pant: ruta global de Windows, select_image respondió a {} ms",
                entered.elapsed().as_millis()
            ));
        }
        return;
    }
    if cached.video == Some(pressed) {
        if let Err(error) = screen::toggle(app) {
            screen::report_error(app, error);
        }
        return;
    }
    if cached.library == Some(pressed) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = library::library_toggle(app).await;
        });
        return;
    }
    if cached.replay == Some(pressed) {
        if let Err(error) = replay::save(app) {
            replay::report_error(app, error);
        }
    }
}

/// Every global shortcut the user configured, in dispatch order.
fn configured_hotkeys(cache: &HotkeyCache) -> Vec<Shortcut> {
    let extra = cache.dictation;
    [cache.voice, cache.video, cache.image, cache.library, cache.replay,
        extra.hold, extra.send, extra.edit, extra.paste_last, extra.copy_last]
        .into_iter()
        .flatten()
        .collect()
}
/// Pause before retry `attempt` (0-based) of a shortcut that failed to register:
/// 2 s, 4 s, 8 s… up to one minute, and no retry after `HOTKEY_RETRY_ATTEMPTS`.
const HOTKEY_RETRY_ATTEMPTS: u32 = 40;
fn hotkey_retry_delay(attempt: u32) -> Option<std::time::Duration> {
    (attempt < HOTKEY_RETRY_ATTEMPTS)
        .then(|| std::time::Duration::from_secs((2u64 << attempt.min(5)).min(60)))
}
#[cfg(test)]
mod hotkey_retry_tests {
    use super::*;
    #[test]
    fn failed_shortcuts_are_retried_with_a_bounded_backoff() {
        let delays: Vec<u64> = (0..8).map(|a| hotkey_retry_delay(a).unwrap().as_secs()).collect();
        assert_eq!(delays, [2, 4, 8, 16, 32, 60, 60, 60]);
        assert!(hotkey_retry_delay(HOTKEY_RETRY_ATTEMPTS).is_none());
        let total: u64 = (0..HOTKEY_RETRY_ATTEMPTS).filter_map(hotkey_retry_delay).map(|d| d.as_secs()).sum();
        assert!(total <= 45 * 60, "gives up within the first hour ({total} s)");
    }
    #[test]
    fn every_configured_shortcut_is_watched() {
        let key = |s: &str| shortcuts::parse(s).ok();
        let cache = HotkeyCache {
            voice: key("Alt+Space"),
            library: key("Alt+C"),
            dictation: dictation_options::HotkeyMap { hold: key("F8"), ..Default::default() },
            ..Default::default()
        };
        assert_eq!(configured_hotkeys(&cache).len(), 3);
        assert!(configured_hotkeys(&HotkeyCache::default()).is_empty());
    }
}
/// A shortcut another program (or a Whispera instance still exiting) held at startup used
/// to stay dead until the next restart: Alt+C or the dictation key "sometimes" did nothing.
/// Retries in the background, sleeping between tries; the thread ends once all are live.
fn retry_missing_hotkeys(app: &tauri::AppHandle) {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let app = app.clone();
    let _ = std::thread::Builder::new()
        .name("whispera-hotkey-retry".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut attempt = 0;
            loop {
                let missing: Vec<Shortcut> = configured_hotkeys(&sync_hotkeys(&app))
                    .into_iter()
                    // Hook-managed shortcuts (bare PrintScreen, Copilot, IntlBackslash) do not use RegisterHotKey.
                    .filter(|key| !shortcuts::is_hook_managed(*key))
                    .filter(|key| !app.global_shortcut().is_registered(*key))
                    .collect();
                if missing.is_empty() {
                    return;
                }
                let Some(delay) = hotkey_retry_delay(attempt) else {
                    let _ = app.state::<Store>().event("Atajos globales: siguen ocupados por otra aplicación. Elegí otro atajo en Configuración.");
                    return;
                };
                attempt += 1;
                std::thread::sleep(delay);
                // Never fight the shortcut recorder, which unregisters keys on purpose.
                if app.state::<shortcuts::Capture>().active.load(Ordering::SeqCst) {
                    continue;
                }
                for key in missing {
                    if !app.global_shortcut().is_registered(key) && app.global_shortcut().register(key).is_ok() {
                        let _ = app.state::<Store>().event(&format!("Atajo global recuperado: {key}"));
                    }
                }
            }
        });
}

#[tauri::command]
fn open_groq_console(window: tauri::WebviewWindow) -> Result<(), String> {
    settings_window(&window)?;
    platform::open_url("https://console.groq.com/keys")
}

#[tauri::command]
async fn snapshot(app: tauri::AppHandle) -> Result<Snapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let store = app.state::<Store>();
        let settings: Settings = store.get("settings")?;
        health::set_watchdog(&app, settings.watchdog);
        let key_configured = stt_providers::active_profile_ready(&settings);
        Ok(Snapshot {
            settings,
            rules: store.get("rules")?,
            history: store.history()?,
            key_configured,
            logs: store.logs()?,
            native: true,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn audio_input_devices() -> Vec<String> {
    tauri::async_runtime::spawn_blocking(audio::input_devices).await.unwrap_or_default()
}
/// Settings, credentials, models and file imports are only driven from the Settings
/// window (`main`, which also hosts Onboarding). Overlays, the recorder, the clipboard
/// panel and media viewers must not reach them even if their page is compromised.
pub(crate) fn settings_window(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err("Esta acción solo está disponible desde Configuración".into())
    }
}
// Status reads the manifest and stats model files, possibly on a slow or
// sleeping drive: keep it off the main (UI) thread.
#[tauri::command]
async fn local_models() -> Result<local_asr::Status, String> {
    tauri::async_runtime::spawn_blocking(local_asr::status)
        .await
        .map_err(|e| e.to_string())
}
#[tauri::command]
async fn local_model_install(window: tauri::WebviewWindow, id: String) -> Result<(), String> {
    settings_window(&window)?;
    local_asr::install(id).await
}
#[tauri::command]
fn local_model_cancel(window: tauri::WebviewWindow) -> Result<(), String> {
    settings_window(&window)?;
    local_asr::cancel();
    Ok(())
}
// Removing waits for a dictation holding the model and deletes files: never on the main thread.
#[tauri::command]
async fn local_model_remove(window: tauri::WebviewWindow, id: String) -> Result<(), String> {
    settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || local_asr::remove(&id))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn local_model_import(
    window: tauri::WebviewWindow,
    path: String,
    name: Option<String>,
) -> Result<local_models_custom::CustomModelEntry, String> {
    settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        local_asr::import_custom_model(std::path::Path::new(&path), name.as_deref())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn local_models_scan_hf(
    window: tauri::WebviewWindow,
) -> Result<Vec<local_models_custom::HfFoundModel>, String> {
    settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(local_asr::scan_hf_models)
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn local_model_import_hf(
    window: tauri::WebviewWindow,
    path: String,
    name: Option<String>,
) -> Result<local_models_custom::CustomModelEntry, String> {
    settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        local_asr::import_hf_model(std::path::Path::new(&path), name.as_deref())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn stt_profile_statuses(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<Vec<stt_providers::SttProfileStatus>, String> {
    settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let settings: Settings = app.state::<Store>().get("settings")?;
        Ok(stt_providers::profile_statuses(&settings))
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn save_stt_profile_key(
    window: tauri::WebviewWindow,
    profile_id: String,
    key: String,
) -> Result<(), String> {
    settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || stt_providers::save_key(&profile_id, &key))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn delete_stt_profile_key(
    window: tauri::WebviewWindow,
    profile_id: String,
) -> Result<(), String> {
    settings_window(&window)?;
    // Removing the first key promotes the next one, so the profile keeps working.
    tauri::async_runtime::spawn_blocking(move || key_pool::remove(&profile_id, 1))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn stt_key_slots(
    window: tauri::WebviewWindow,
    profile_id: String,
) -> Result<Vec<key_pool::KeySlot>, String> {
    settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        stt_providers::validate_profile_id(&profile_id)?;
        Ok(key_pool::status(&profile_id))
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn add_stt_key(
    window: tauri::WebviewWindow,
    profile_id: String,
    key: String,
) -> Result<u8, String> {
    settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || key_pool::add(&profile_id, &key))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn remove_stt_key(
    window: tauri::WebviewWindow,
    profile_id: String,
    slot: u8,
) -> Result<(), String> {
    settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || key_pool::remove(&profile_id, slot))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn test_stt_profile(
    window: tauri::WebviewWindow,
    profile: stt_providers::SttProfile,
    key_override: Option<String>,
) -> Result<stt_providers::SttTestResult, String> {
    settings_window(&window)?;
    stt_providers::test_profile(&profile, key_override).await
}
#[tauri::command]
async fn gpu_health_status(
    window: tauri::WebviewWindow,
) -> Result<Vec<gpu_health::GpuFailure>, String> {
    settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(gpu_health::failures)
        .await
        .map_err(|e| e.to_string())
}
#[tauri::command]
async fn gpu_health_reset(window: tauri::WebviewWindow) -> Result<(), String> {
    settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(gpu_health::reset)
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn read_settings(app: tauri::AppHandle) -> Result<Settings, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let settings: Settings = app.state::<Store>().get("settings")?;
        health::set_watchdog(&app, settings.watchdog);
        Ok(settings)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn read_history(app: tauri::AppHandle) -> Result<Vec<storage::Transcript>, String> {
    tauri::async_runtime::spawn_blocking(move || app.state::<Store>().history())
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn save_transcript(
    id: String,
    text: String,
    app: tauri::AppHandle,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<Store>().update_transcript(&id, &text)?;
        app.state::<engine::Engine>().recorder.change(|state| {
            if state.session == id && state.phase == "done" {
                state.text = text;
            }
        });
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn save_settings(
    window: tauri::WebviewWindow,
    settings: Settings,
    app: tauri::AppHandle,
) -> Result<(), String> {
    settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let store = app.state::<Store>();
        settings.validate()?;
        let old: Settings = store.get("settings")?;
        let video: screen::Preferences = store.get("screen_preferences").unwrap_or_default();
        // An unparseable video/capture key cannot collide; it must not block saving.
        let dictation = shortcuts::parse(&settings.hotkey)?;
        if [&video.hotkey, &video.image_hotkey]
            .into_iter()
            .any(|value| shortcuts::parse(value).is_ok_and(|key| key == dictation))
        {
            return Err("El atajo de dictado debe ser distinto de los de video y captura".into());
        }
        dictation_options::ensure_free(&app, &[dictation])?;
        // A download in flight writes into the folder chosen when it started.
        if old.models_dir.trim() != settings.models_dir.trim() && local_asr::install_busy() {
            return Err("Esperá a que termine la descarga del modelo para cambiar la carpeta de modelos".into());
        }
        shortcuts::update(&app, &old.hotkey, &settings.hotkey)?;
        store.put("settings", &settings)?;
        let _ = tauri::Emitter::emit_to(&app, "recorder", "settings-changed", ());
        // A removed profile's key must not survive for a future profile that reuses its id.
        stt_providers::forget_removed_profile_keys(&old.stt_profiles, &settings.stt_profiles);
        local_asr::set_custom_models_dir(&settings.models_dir);
        wallpaper::remove_replaced(&old.app_background_image, &settings.app_background_image);
        health::set_watchdog(&app, settings.watchdog);
        memory_guard::set_low_memory_mode(settings.low_memory_mode);
        sync_hotkeys(&app);
        // Never speculatively load a ~600 MB local model just because Settings saved
        // (dictation already preloads in parallel on shortcut press in `engine.rs`).
        // If the user switched away from local mode, changed the local model, or enabled
        // Light mode, drop any idle loaded model immediately instead of pinning RAM.
        let model_changed = old.transcription_engine != settings.transcription_engine
            || old.local_model != settings.local_model;
        if settings.transcription_engine != "local"
            || model_changed
            || (settings.low_memory_mode && !old.low_memory_mode)
        {
            let _ = local_asr::release_if_idle();
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn read_rules(app: tauri::AppHandle) -> Result<Vec<Rule>, String> {
    tauri::async_runtime::spawn_blocking(move || app.state::<Store>().get("rules"))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn save_rules(
    window: tauri::WebviewWindow,
    rules: Vec<Rule>,
    expected_rules: Vec<Rule>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        groq::validate_rules(&rules)?;
        app.state::<Store>().replace_rules(&rules, &expected_rules)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn save_api_key(window: tauri::WebviewWindow, key: String) -> Result<(), String> {
    settings_window(&window)?;
    store_api_key(key).await
}
async fn store_api_key(key: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let key = key.trim();
        if key.is_empty() || key.len() > 1024 || key.chars().any(char::is_whitespace) {
            return Err("Clave no valida".into());
        }
        groq::save_key(key)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn transcribe_file(
    window: tauri::WebviewWindow,
    path: String,
    app: tauri::AppHandle,
    store: State<'_, Store>,
) -> Result<String, String> {
    settings_window(&window)?;
    let _updating = updates::work(&app)?;
    let engine = app.state::<engine::Engine>();
    {
        let _lock = engine.gate.lock().map_err(|_| "Motor ocupado")?;
        if health::busy(&engine.recorder.snapshot().phase)
            || engine
                .processing
                .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return Err("Termina la grabacion o transcripcion actual antes de importar".into());
        }
    }
    struct Permit<'a>(&'a std::sync::atomic::AtomicBool);
    impl Drop for Permit<'_> {
        fn drop(&mut self) {
            self.0.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let _permit = Permit(&engine.processing);
    let settings: Settings = store.get("settings")?;
    let rules: Vec<Rule> = store.get("rules")?;
    store.event("Transcripcion de archivo iniciada")?;
    let source = std::path::PathBuf::from(&path);
    let binary = screen::ffmpeg(&app).ok();
    // Any length and any container: split into parts with fallbacks (file_transcribe.rs).
    let result =
        file_transcribe::transcribe(&app, window.label(), binary, source, settings.clone(), rules).await;
    match result {
        Ok(text) => {
            store.append(&text)?;
            store.event("Transcripcion guardada en historial")?;
            if settings.auto_copy && app.clipboard().write_text(&text).is_err() {
                store.event("No se pudo copiar. El texto permanece en Historial.")?;
            }
            Ok(text)
        }
        Err(e) => {
            let _ = store.event(&e);
            Err(e)
        }
    }
}
#[tauri::command]
fn import_legacy(window: tauri::WebviewWindow, path: String, store: State<Store>) -> Result<String, String> {
    settings_window(&window)?;
    legacy::import(&store, std::path::Path::new(&path))
}

#[tauri::command]
async fn import_groq_key(window: tauri::WebviewWindow, path: String) -> Result<(), String> {
    settings_window(&window)?;
    let path = std::path::Path::new(&path);
    let mut key = String::new();
    if let Ok(values) = dotenvy::from_path_iter(path.join(".env")) {
        for (name, value) in values.flatten() {
            if name == "GROQ_API_KEY" {
                key = value;
                break;
            }
        }
    }
    if key.is_empty() {
        if let Ok(bytes) = std::fs::read(path.join("whispera.settings.json")) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                key = value
                    .get("groq_api_key")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .into();
            }
        }
    }
    if key.is_empty() {
        return Err("No se encontro una clave Groq en esa carpeta".into());
    }
    store_api_key(key).await
}
#[tauri::command]
fn copy_text(text: String, app: tauri::AppHandle) -> Result<(), String> {
    app.clipboard().write_text(text).map_err(|e| e.to_string())
}
fn show_recorder(app: tauri::AppHandle) -> Result<(), String> {
    RECORDER_IDLE_GEN.fetch_add(1, Ordering::SeqCst);
    prepare_recorder(app, true)
}
#[tauri::command]
async fn toggle_recorder(window: tauri::WebviewWindow, app: tauri::AppHandle) -> Result<(), String> {
    if window.label() != "main" { return Err("Control disponible únicamente en Configuración".into()); }
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(recorder) = app.get_webview_window("recorder") {
            if recorder.is_visible().map_err(|e| e.to_string())? {
                floating_window::hide_passive(&recorder)?;
                set_webview_visible(&recorder, false);
                return Ok(());
            }
        }
        prepare_recorder(app, true)
    }).await.map_err(|e| e.to_string())?
}
/// Serializes building/showing the recorder with its idle destruction, so a shortcut can
/// never show a window that a timer is destroying at the same moment.
static RECORDER_LIFECYCLE: Mutex<()> = Mutex::new(());
/// Never called on the main thread: it may build a WebView2 or wait for a retiring one.
fn prepare_recorder(app: tauri::AppHandle, visible: bool) -> Result<(), String> {
    let _lifecycle = RECORDER_LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(w) = lifecycle::usable(&app, "recorder") {
        // Show via SWP_SHOWWINDOW|SWP_NOACTIVATE so tao's ShowWindow(SW_SHOW) never steals focus.
        if visible {
            set_webview_visible(&w, true);
            floating_window::show_passive(&w)?;
            let _ = tauri::Emitter::emit_to(&app, "recorder", "recorder-shown", ());
        } else {
            floating_window::apply_passive(&w)?;
            floating_window::hide_passive(&w)?;
            set_webview_visible(&w, false);
        }
        return Ok(());
    }
    let window = tauri::WebviewWindowBuilder::new(
        &app,
        "recorder",
        tauri::WebviewUrl::App("recorder.html".into()),
    )
    .title("Whispera · Grabadora")
    .inner_size(520., 520.)
    .transparent(true)
    .decorations(false)
    .shadow(false)
    .skip_taskbar(true)
    .always_on_top(true)
    .resizable(false)
    .focused(false)
    .visible(false)
    .build()
    .map_err(|e| e.to_string())?;
    memory_guard::watch_renderer(&window);
    #[cfg(target_os = "linux")]
    floating_window::place_recorder(&window)?;
    if visible {
        set_webview_visible(&window, true);
        floating_window::show_passive(&window)?;
        let _ = tauri::Emitter::emit_to(&app, "recorder", "recorder-shown", ());
    } else {
        floating_window::apply_passive(&window)?;
        floating_window::hide_passive(&window)?;
        set_webview_visible(&window, false);
    }
    Ok(())
}
/// Destroys the hidden, idle recorder WebView. `generation` (from the idle timer) is
/// cancelled by any show in between. The next dictation rebuilds it after the microphone
/// is already open, so no audio is lost. Returns whether it is going away.
pub(crate) fn release_recorder(app: &tauri::AppHandle, generation: Option<u64>, release_with_error: bool) -> bool {
    // Being shown or built right now: not idle.
    let Ok(_lifecycle) = RECORDER_LIFECYCLE.try_lock() else { return false; };
    let Some(window) = app.get_webview_window("recorder") else { return false; };
    if lifecycle::is_retiring("recorder")
        || generation.is_some_and(|g| RECORDER_IDLE_GEN.load(Ordering::SeqCst) != g)
    {
        return false;
    }
    #[cfg(windows)]
    if RECORDER_SHOW_REQUESTED.load(Ordering::SeqCst) {
        return false;
    }
    if floating_window::on_screen(&window) || engine::take_active(app) {
        return false;
    }
    let Some(engine) = app.try_state::<engine::Engine>() else { return false; };
    let state = engine.recorder.snapshot();
    if !lifecycle::recorder_idle(&state.phase, engine.processing.load(Ordering::SeqCst), &state.error, release_with_error) {
        return false;
    }
    lifecycle::retire(&window)
}

#[tauri::command]
fn settings_window_action(window:tauri::WebviewWindow,action:String)->Result<bool,String>{
    if window.label()!="main"{return Err("Control disponible únicamente en Configuración".into());}
    match action.as_str(){
        "state"=>{},
        "minimize"=>window.minimize().map_err(|e|e.to_string())?,
        "maximize"=>{if window.is_maximized().map_err(|e|e.to_string())?{window.unmaximize().map_err(|e|e.to_string())?;}else{window.maximize().map_err(|e|e.to_string())?;}},
        // Settings is destroyed on close: do not query a window that is going away.
        "close"=>{window.close().map_err(|e|e.to_string())?;return Ok(false);},
        _=>return Err("Acción de ventana no válida".into()),
    }
    window.is_maximized().map_err(|e|e.to_string())
}
/// Prevents Windows 11 Efficiency Mode / EcoQoS from throttling Whispera's
/// background process while games or builds saturate the CPU.
fn disable_power_throttling() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{
            GetCurrentProcess, ProcessPowerThrottling, SetProcessInformation,
            PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            PROCESS_POWER_THROTTLING_STATE,
        };
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        let _ = SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&state as *const PROCESS_POWER_THROTTLING_STATE).cast(),
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
    }
}
/// Elevates a dedicated latency-sensitive thread (audio worker, focus tracker)
/// so short wakeups are not delayed under heavy CPU load.
pub(crate) fn boost_current_thread() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
        };
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}
/// Scoped boost for pooled worker threads handling hotkey dispatch, restoring
/// the original priority on drop so unrelated pooled tasks do not stay elevated.
struct ThreadBoost {
    #[cfg(windows)]
    previous: i32,
}
impl ThreadBoost {
    fn enter() -> Self {
        #[cfg(windows)]
        let previous = unsafe {
            use windows::Win32::System::Threading::{GetCurrentThread, GetThreadPriority};
            GetThreadPriority(GetCurrentThread())
        };
        boost_current_thread();
        Self {
            #[cfg(windows)]
            previous,
        }
    }
}
impl Drop for ThreadBoost {
    fn drop(&mut self) {
        #[cfg(windows)]
        if self.previous != i32::MAX {
            unsafe {
                use windows::Win32::System::Threading::{
                    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY,
                };
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY(self.previous));
            }
        }
    }
}
/// Releases caches only. The working set is no longer emptied: that pushed the keyboard
/// hook, the capture code and its state out of RAM, so on a loaded PC the first Print
/// Screen after a pause waited on the disk, missed the hook deadline and was lost.
fn trim_idle_memory(app: &tauri::AppHandle) {
    if let Some(store) = app.try_state::<Store>() {
        store.shrink_memory();
    }
}
static MAIN_IDLE_GEN: AtomicU64 = AtomicU64::new(0);
static RECORDER_IDLE_GEN: AtomicU64 = AtomicU64::new(0);
#[cfg(windows)]
static RECORDER_SHOW_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn schedule_working_set_trim(app: tauri::AppHandle) {
    let generation = MAIN_IDLE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(15)).await;
        if MAIN_IDLE_GEN.load(Ordering::SeqCst) != generation {
            return;
        }
        let _ = tauri::async_runtime::spawn_blocking(move || {
            if MAIN_IDLE_GEN.load(Ordering::SeqCst) != generation {
                return;
            }
            if app
                .get_webview_window("main")
                .and_then(|w| w.is_visible().ok())
                .unwrap_or(false)
            {
                return;
            }
            let engine_busy = app
                .try_state::<engine::Engine>()
                .is_some_and(|e| {
                    health::busy(&e.recorder.snapshot().phase)
                        || e.processing.load(Ordering::SeqCst)
                });
            if engine_busy || screen::busy(&app) {
                return;
            }
            trim_idle_memory(&app);
        })
        .await;
    });
}
/// Applies native Windows 11 Mica translucency and rounded corners to the
/// frameless Settings window so the desktop wallpaper shows softly through
/// the UI surfaces (matching Syka Code's `mica` backdrop).
///
/// NOTE: Do NOT call `DwmExtendFrameIntoClientArea(-1)` here: Tauri/tao keeps
/// `WS_CAPTION | WS_SYSMENU` on undecorated windows for snap/shadow support, and
/// extending the frame causes DWM to paint classic Win32 caption buttons on top
/// of the custom title bar. `window-vibrancy::apply_mica` (Tauri's own Mica
/// implementation) sets only `DWMWA_USE_IMMERSIVE_DARK_MODE` and
/// `DWMWA_SYSTEMBACKDROP_TYPE` and relies on `transparent(true)`.
fn apply_settings_backdrop(window: &tauri::WebviewWindow) {
    #[cfg(windows)]
    {
        let clone = window.clone();
        let _ = window.run_on_main_thread(move || {
            let Ok(raw) = clone.hwnd() else { return; };
            unsafe {
                use windows::Win32::{
                    Foundation::HWND,
                    Graphics::Dwm::{
                        DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
                        DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
                    },
                };
                let hwnd = HWND(raw.0);
                let dark = 1u32;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE,
                    (&dark as *const u32).cast(),
                    4,
                );
                // 2 = DWMSBT_MAINWINDOW (Windows 11 Mica material).
                let mica = DWMSBT_MAINWINDOW.0 as u32;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_SYSTEMBACKDROP_TYPE,
                    (&mica as *const u32).cast(),
                    4,
                );
                // 2 = DWMWCP_ROUND
                let round = 2u32;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    (&round as *const u32).cast(),
                    4,
                );
            }
        });
    }
    #[cfg(not(windows))]
    let _ = window;
}
/// Switches WebView2 memory target between LOW and NORMAL, and optionally calls
/// `TrySuspend` when hidden so idle Chromium renderers flush caches and trim RAM.
pub(crate) fn set_webview_memory_low(window: &tauri::WebviewWindow, low: bool, suspend: bool) {
    #[cfg(windows)]
    {
        let _ = window.with_webview(move |webview| unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::{
                ICoreWebView2_19, ICoreWebView2_3,
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
            };
            use webview2_com::TrySuspendCompletedHandler;
            use windows::core::Interface;
            let Ok(core) = webview.controller().CoreWebView2() else { return; };
            if !low {
                if let Ok(v3) = core.cast::<ICoreWebView2_3>() {
                    let _ = v3.Resume();
                }
            }
            if let Ok(v19) = core.cast::<ICoreWebView2_19>() {
                let level = if low {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
                } else {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
                };
                let _ = v19.SetMemoryUsageTargetLevel(level);
            }
            if low && suspend {
                if let Ok(v3) = core.cast::<ICoreWebView2_3>() {
                    let handler = TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));
                    let _ = v3.TrySuspend(&handler);
                }
            }
        });
    }
    #[cfg(not(windows))]
    let _ = (window, low, suspend);
}
#[cfg(windows)]
fn park_recorder_webview(window: &tauri::WebviewWindow, generation: u64, suspend: bool, low: bool) {
    let current = window.clone();
    let _ = window.with_webview(move |webview| unsafe {
        use webview2_com::{
            Microsoft::Web::WebView2::Win32::{
                ICoreWebView2_19, ICoreWebView2_3, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
            },
            TrySuspendCompletedHandler,
        };
        use windows::core::Interface;

        // with_webview runs on the owning UI thread. A timer may have queued this
        // callback before a new take or a show request reached that thread.
        let still_parked = || {
            RECORDER_IDLE_GEN.load(Ordering::SeqCst) == generation
                && !RECORDER_SHOW_REQUESTED.load(Ordering::SeqCst)
                && !floating_window::on_screen(&current)
                && !engine::take_active(current.app_handle())
        };
        if !still_parked() {
            return;
        }
        let controller = webview.controller();
        if controller.SetIsVisible(false).is_err() || !suspend {
            return;
        }
        let Ok(core) = controller.CoreWebView2() else { return; };
        if low {
            if let Ok(v19) = core.cast::<ICoreWebView2_19>() {
                let _ = v19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
            }
        }
        if !still_parked() {
            return;
        }
        if let Ok(v3) = core.cast::<ICoreWebView2_3>() {
            let handler = TrySuspendCompletedHandler::create(Box::new(move |_, suspended| {
                // TrySuspend can finish after a show request resumed WebView2
                // but before Windows applied its visible region.
                if suspended && (RECORDER_SHOW_REQUESTED.load(Ordering::SeqCst)
                    || floating_window::on_screen(&current)
                    || engine::take_active(current.app_handle()))
                {
                    set_webview_visible(&current, true);
                }
                Ok(())
            }));
            let _ = v3.TrySuspend(&handler);
        }
    });
}

/// Settings minimized: neither WebView2 nor wry stops rendering on their own, so previews and
/// animations kept the GPU and renderer processes busy for a window nobody sees. Only hidden,
/// not suspended: work in progress keeps running and restoring is immediate.
fn main_minimized(window: &tauri::Window, minimized: bool) {
    static MINIMIZED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if MINIMIZED.swap(minimized, Ordering::SeqCst) == minimized { return; }
    let Some(webview) = window.app_handle().get_webview_window("main") else { return };
    if !minimized {
        set_webview_visible(&webview, true);
        return;
    }
    #[cfg(windows)]
    let _ = webview.with_webview(|webview| unsafe {
        let _ = webview.controller().SetIsVisible(false);
    });
}

/// Tells WebView2 itself whether the window is visible so `document.hidden`
/// becomes reliable, Chromium stops compositing, and hidden windows trim RAM.
pub(crate) fn set_webview_visible(window: &tauri::WebviewWindow, visible: bool) {
    let label = window.label().to_string();
    if visible {
        health::notify_visible(window.app_handle());
        if label == "recorder" {
            #[cfg(windows)]
            RECORDER_SHOW_REQUESTED.store(true, Ordering::SeqCst);
            RECORDER_IDLE_GEN.fetch_add(1, Ordering::SeqCst);
        } else if label == "main" {
            MAIN_IDLE_GEN.fetch_add(1, Ordering::SeqCst);
        }
        #[cfg(windows)]
        {
            let _ = window.with_webview(move |webview| unsafe {
                use webview2_com::Microsoft::Web::WebView2::Win32::{
                    ICoreWebView2_19, ICoreWebView2_3,
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
                };
                use windows::core::Interface;
                let controller = webview.controller();
                if let Ok(core) = controller.CoreWebView2() {
                    if let Ok(v3) = core.cast::<ICoreWebView2_3>() {
                        let _ = v3.Resume();
                    }
                    if let Ok(v19) = core.cast::<ICoreWebView2_19>() {
                        let _ = v19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
                    }
                }
                let _ = controller.SetIsVisible(true);
            });
        }
        return;
    }

    if label == "recorder" {
        #[cfg(windows)]
        RECORDER_SHOW_REQUESTED.store(false, Ordering::SeqCst);
        let generation = RECORDER_IDLE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
        #[cfg(windows)]
        park_recorder_webview(window, generation, false, false);
        // Suspend recorder after 15s idle (keeping NORMAL memory target for < 40 ms wake);
        // drop to LOW memory target after 3 minutes, and destroy the WebView after 5 minutes
        // (60 s in Light mode or low RAM): with no WebView left Chromium also ends its GPU
        // and browser processes.
        let app = window.app_handle().clone();
        tauri::async_runtime::spawn(async move {
            const PARK_AFTER: std::time::Duration = std::time::Duration::from_secs(15);
            const LOW_AFTER: std::time::Duration = std::time::Duration::from_secs(180);
            tokio::time::sleep(PARK_AFTER).await;
            if RECORDER_IDLE_GEN.load(Ordering::SeqCst) != generation {
                return;
            }
            let lean = memory_guard::lean();
            if let Some(w) = app.get_webview_window("recorder") {
                if !floating_window::on_screen(&w) {
                    #[cfg(windows)]
                    park_recorder_webview(&w, generation, true, lean);
                    let trim_app = app.clone();
                    let _ = tauri::async_runtime::spawn_blocking(move || {
                        if RECORDER_IDLE_GEN.load(Ordering::SeqCst) != generation {
                            return;
                        }
                        if !trim_app
                            .get_webview_window("main")
                            .and_then(|m| m.is_visible().ok())
                            .unwrap_or(false)
                            && !screen::busy(&trim_app)
                        {
                            trim_idle_memory(&trim_app);
                        }
                    })
                    .await;
                }
            }
            let release_after = lifecycle::recorder_release_after(lean);
            let mut waited = PARK_AFTER;
            if release_after > LOW_AFTER {
                tokio::time::sleep(LOW_AFTER - PARK_AFTER).await;
                waited = LOW_AFTER;
                if RECORDER_IDLE_GEN.load(Ordering::SeqCst) != generation {
                    return;
                }
                #[cfg(windows)]
                if let Some(w) = app.get_webview_window("recorder") {
                    park_recorder_webview(&w, generation, true, true);
                }
            }
            tokio::time::sleep(release_after.saturating_sub(waited)).await;
            if RECORDER_IDLE_GEN.load(Ordering::SeqCst) != generation {
                return;
            }
            let _ = tauri::async_runtime::spawn_blocking(move || {
                release_recorder(&app, Some(generation), false);
            })
            .await;
        });
        return;
    }

    let suspend = label == "main";
    #[cfg(windows)]
    {
        let _ = window.with_webview(move |webview| unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::{
                ICoreWebView2_19, ICoreWebView2_3,
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
            };
            use webview2_com::TrySuspendCompletedHandler;
            use windows::core::Interface;
            let controller = webview.controller();
            let _ = controller.SetIsVisible(false);
            if let Ok(core) = controller.CoreWebView2() {
                if let Ok(v19) = core.cast::<ICoreWebView2_19>() {
                    let _ = v19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
                }
                if suspend {
                    if let Ok(v3) = core.cast::<ICoreWebView2_3>() {
                        let handler = TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));
                        let _ = v3.TrySuspend(&handler);
                    }
                }
            }
        });
    }
    if suspend {
        schedule_working_set_trim(window.app_handle().clone());
    }
}
/// Where Settings was when it was last closed, so a rebuilt window opens in the same place.
static SETTINGS_GEOMETRY: Mutex<Option<(tauri::PhysicalPosition<i32>, tauri::PhysicalSize<u32>, bool)>> = Mutex::new(None);
static SETTINGS_BUILD: Mutex<()> = Mutex::new(());
fn remember_settings_geometry(window: &tauri::Window) {
    if let (Ok(position), Ok(size)) = (window.outer_position(), window.inner_size()) {
        let maximized = window.is_maximized().unwrap_or(false);
        *SETTINGS_GEOMETRY.lock().unwrap_or_else(|e| e.into_inner()) = Some((position, size, maximized));
    }
}
/// Builds Settings (`main`) like `tauri.conf.json` does. `view` opens a section directly
/// (`?view=updates`, `?view=import`), since a fresh page would miss an event sent now.
/// Never called on the main thread: building a WebView2 there would deadlock.
fn build_settings_window(app: &tauri::AppHandle, view: Option<&str>) -> Result<tauri::WebviewWindow, String> {
    let url = match view {
        Some(view) => format!("index.html?view={view}"),
        None => "index.html".to_string(),
    };
    let window = tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::App(url.into()))
        .title("Whispera · Configuración")
        .inner_size(900., 720.)
        .min_inner_size(620., 520.)
        .transparent(true)
        .decorations(false)
        .visible(false)
        .build()
        .map_err(|e| e.to_string())?;
    if let Ok(icon) = tauri::image::Image::from_bytes(include_bytes!("../icons/perro/64x64.png")) {
        let _ = window.set_icon(icon);
    }
    let geometry = *SETTINGS_GEOMETRY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((position, size, maximized)) = geometry {
        // A monitor unplugged since then must not leave Settings off screen.
        let visible = app.available_monitors().unwrap_or_default().iter().any(|monitor| {
            let (origin, extent) = (monitor.position(), monitor.size());
            let (x, y) = (position.x + 48, position.y + 16);
            x >= origin.x && y >= origin.y && x < origin.x + extent.width as i32 && y < origin.y + extent.height as i32
        });
        if visible {
            let _ = window.set_size(size);
            let _ = window.set_position(position);
        }
        if maximized {
            let _ = window.maximize();
        }
    }
    apply_settings_backdrop(&window);
    memory_guard::watch_renderer(&window);
    Ok(window)
}
/// Opens Settings, rebuilding it if it was destroyed on close or while idle. Safe on any
/// thread: an existing window is shown at once; a missing one is built on a worker.
fn open_settings_view(app: tauri::AppHandle, view: Option<&'static str>, event: Option<&'static str>) -> Result<(), String> {
    if let Some(window) = lifecycle::usable(&app, "main") {
        show_settings(&app, &window)?;
        if let Some(event) = event {
            tauri::Emitter::emit_to(&app, "main", event, ()).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let result = (|| {
            let _build = SETTINGS_BUILD.lock().unwrap_or_else(|e| e.into_inner());
            // Another request may have rebuilt it meanwhile: reuse that one.
            if let Some(window) = lifecycle::usable(&app, "main") {
                show_settings(&app, &window)?;
                if let Some(event) = event {
                    let _ = tauri::Emitter::emit_to(&app, "main", event, ());
                }
                return Ok(());
            }
            let window = build_settings_window(&app, view)?;
            show_settings(&app, &window)
        })();
        if let Err(error) = result {
            let _ = app.state::<Store>().event(&format!("Configuración: {error}"));
        }
    });
    Ok(())
}
#[tauri::command]
fn open_settings(app: tauri::AppHandle) -> Result<(), String> {
    open_settings_view(app, None, None)
}
fn show_settings(app: &tauri::AppHandle, w: &tauri::WebviewWindow) -> Result<(), String> {
    let _ = library::hide(app);
    set_webview_visible(w, true);
    w.unminimize().map_err(|e| e.to_string())?;
    w.show().map_err(|e| e.to_string())?;
    let window = w.clone();
    w.run_on_main_thread(move || {
        #[cfg(windows)]
        if let Ok(handle) = window.hwnd() {
            // Restore even if an external hide left the toolkit visibility flag stale.
            unsafe {
                use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::{ShowWindow, SetForegroundWindow, SW_RESTORE}};
                let _ = ShowWindow(HWND(handle.0), SW_RESTORE);
                let _ = SetForegroundWindow(HWND(handle.0));
            }
        }
        let _ = window.set_focus();
    }).map_err(|e| e.to_string())
}
#[tauri::command]
fn open_updates(app: tauri::AppHandle) -> Result<(), String> {
    open_settings_view(app, Some("updates"), Some("updater-open"))
}
#[tauri::command]
async fn open_recording_details(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(w) = app.get_webview_window("details") {
            w.show().map_err(|e| e.to_string())?;
            return w.set_focus().map_err(|e| e.to_string());
        }
        tauri::WebviewWindowBuilder::new(
            &app,
            "details",
            tauri::WebviewUrl::App("index.html?view=details".into()),
        )
        .title("Whispera - Audios y transcripcion")
        .inner_size(700., 640.)
        .min_inner_size(540., 480.)
        .build()
        .map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn open_import(app: tauri::AppHandle) -> Result<(), String> {
    open_settings_view(app, Some("import"), Some("file-import-open"))
}

static APP_STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
fn main() {
    let _ = APP_STARTED.set(std::time::Instant::now());
    // A drag helper never opens the profile, registers shortcuts, or starts audio.
    if let Some(code) = native_drag::helper_entry() { std::process::exit(code); }
    #[cfg(target_os = "linux")]
    linux::prepare_environment();
    tauri::Builder::default()
        .register_asynchronous_uri_scheme_protocol(library_media::IMAGE_SCHEME, library_media::serve_image)
        .register_asynchronous_uri_scheme_protocol(wallpaper::SCHEME, wallpaper::serve)
        .plugin(tauri_plugin_autostart::Builder::new().app_name("Whispera").args(["--autostart"]).build())
        // A second autostart stays in the tray, but opening Whispera from Start or the
        // desktop while it already runs must show something instead of doing nothing.
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            // Desktops without global shortcuts for applications run this command instead.
            #[cfg(target_os = "linux")]
            if let Some(value) = args.iter().skip_while(|arg| *arg != "--shortcut").nth(1) {
                let choosing = app.try_state::<shortcuts::Capture>().is_none_or(|c| c.active.load(Ordering::SeqCst));
                if let (false, Ok(key)) = (choosing, shortcuts::parse(value)) {
                    let app = app.clone();
                    tauri::async_runtime::spawn_blocking(move || dispatch_shortcut_pressed(&app, key, None));
                }
                return;
            }
            // At sign-in Windows can start Whispera twice (autostart plus an old
            // Startup shortcut); that duplicate must not open a window.
            let early = APP_STARTED.get().is_none_or(|at| at.elapsed() < std::time::Duration::from_secs(30));
            if !early && !args.iter().any(|arg| arg == "--autostart") {
                if let Err(error) = open_settings(app.clone()) { let _ = app.state::<Store>().event(&error); }
            }
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if app
                        .state::<shortcuts::Capture>()
                        .active
                        .load(std::sync::atomic::Ordering::SeqCst)
                    {
                        return;
                    }
                    if event.state == tauri_plugin_global_shortcut::ShortcutState::Released {
                        // Only hold to talk reacts to releasing its key.
                        let app = app.clone();
                        let released = *shortcut;
                        tauri::async_runtime::spawn_blocking(move || {
                            dispatch_shortcut_released(&app, released);
                        });
                        return;
                    }
                    if event.state == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                        // Dispatch off the main thread immediately: 0 SQLite reads on hot path.
                        let app = app.clone();
                        let pressed = *shortcut;
                        tauri::async_runtime::spawn_blocking(move || {
                            dispatch_shortcut_pressed(&app, pressed, None);
                        });
                    }
                })
                .build(),
        )
        .setup(|app| {
            lifecycle::mark_main_thread();
            disable_power_throttling();
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            #[cfg(not(windows))]
            startup::initialize(app.handle()).map_err(std::io::Error::other)?;
            // Set the live window and tray icons explicitly as well as the EXE resource.
            // Windows can otherwise keep the previous icon when the app is upgraded in place.
            if let Some(window) = app.get_webview_window("main") {
                window.set_icon(tauri::image::Image::from_bytes(include_bytes!("../icons/perro/64x64.png"))?)?;
                apply_settings_backdrop(&window);
                memory_guard::watch_renderer(&window);
            }
            paste_focus::start();
            let dir = app.path().app_data_dir()?;
            lifecycle::init(app.path().app_log_dir()?);
            // A redirected data drive may mount after Windows starts tray apps.
            // Do not create a replacement profile while its junction is unavailable.
            // The settings database lives in the profile folder, so wait for that too.
            if std::env::args().any(|arg| arg == "--autostart") {
                let profile = profile::database_path().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()));
                let pending = |path: &std::path::Path| std::fs::symlink_metadata(path).is_ok() && !path.is_dir();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
                while (pending(&dir) || profile.as_deref().is_some_and(pending))
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
            }
            std::fs::create_dir_all(&dir)?;
            let store = profile::open(&dir.join("whispera.sqlite")).map_err(std::io::Error::other)?;
            store
                .event("Whispera 2 iniciada")
                .map_err(std::io::Error::other)?;
            app.manage(store);
            app.manage(RwLock::new(HotkeyCache::default()));
            if let Ok(binary) = screen::ffmpeg(app.handle()) {
                lossless_upload::configure(binary);
            }
            let startup_app=app.handle().clone();
            #[cfg(windows)]
            let icon_marker=dir.join("icon-version.txt");
            tauri::async_runtime::spawn_blocking(move || {
                if let Err(error)=startup::reconcile() {
                    let _=startup_app.state::<Store>().event(&format!("Inicio automático: {error}"));
                }
                #[cfg(windows)]
                startup::refresh_shell_icons(&icon_marker,env!("CARGO_PKG_VERSION"));
            });
            app.manage(library::Library::default());
            library::start(app.handle());
            video_transcript::start(app.handle());
            if let Err(error) = shortcuts::register(app.handle(), &library::hotkey(app.handle())) {
                let _ = app.state::<Store>().event(&format!("Biblioteca: {error}"));
            }
            if let Err(error) = unification::import_screen_settings(&app.state::<Store>()) {
                let _ = app.state::<Store>().event(&format!("Importacion de capturas pendiente: {error}"));
            }
            app.manage(shortcuts::Capture::default());
            app.manage(screen::Screen::new());
            app.manage(capture_session::ImageCapture::default());
            app.manage(screen_editor::Editor::default());
            app.manage(engine::Engine::new(dir.clone()).map_err(std::io::Error::other)?);
            engine::watch_recorder(app.handle().clone());
            app.manage(replay::Replay::default());
            app.manage(video_trim::Editors::default());
            app.manage(convert::Converter::default());
            app.manage(updates::Updates::default());
            updates::start(app.handle());
            health::start(app.handle());
            retention::start(app.handle());
            let settings: Settings = app
                .state::<Store>()
                .get("settings")
                .map_err(std::io::Error::other)?;
            local_asr::set_custom_models_dir(&settings.models_dir);
            tauri::async_runtime::spawn(local_asr::prepare_speech_detector());
            if let Err(e) = shortcuts::register(app.handle(), &settings.hotkey) {
                let _ = app.state::<Store>().event(&e);
            }
            let video: screen::Preferences = app
                .state::<Store>()
                .get("screen_preferences")
                .unwrap_or_default();
            if let Err(e) = shortcuts::register(app.handle(), &video.hotkey) {
                let _ = app.state::<Store>().event(&e);
            }
            if let Err(e) = shortcuts::register(app.handle(), &video.image_hotkey) {
                let _ = app.state::<Store>().event(&e);
            }
            replay::initialize(app.handle());
            dictation_options::register_saved(app.handle());
            sync_hotkeys(app.handle());
            retry_missing_hotkeys(app.handle());
            windows_capture_keys::start(app.handle());
            // Creating the dictation window takes about a second (a new WebView2);
            // do it hidden after startup instead of on the first shortcut press, unless
            // Light mode or low RAM asks to keep startup lean (the microphone still opens
            // before the window, so the first take only shows its recorder later).
            if settings.low_memory_mode || memory_guard::is_low_memory() {
                lifecycle::record("Recorder prewarm skipped (Light mode or low RAM)");
            } else {
                let recorder_app = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    if recorder_app.get_webview_window("recorder").is_none() {
                        let _ = tauri::async_runtime::spawn_blocking(move || prepare_recorder(recorder_app, false)).await;
                    }
                });
            }
            app.manage(tray::TrayMenu::default());
            let tray_icon = tauri::tray::TrayIconBuilder::new();
            #[cfg(target_os = "linux")]
            let tray_icon = tray_icon.menu(&tray::native_menu(app.handle())?).on_menu_event(|app, event| tray::run(app, event.id().as_ref()));
            tray_icon
                .icon(tauri::image::Image::from_bytes(include_bytes!("../icons/perro/32x32.png"))?)
                .tooltip("Whispera")
                // Whispera draws its own menu next to the cursor on either click.
                .on_tray_icon_event(|tray, event| {
                    if let tauri::tray::TrayIconEvent::Click { button_state: tauri::tray::MouseButtonState::Up, position, .. } = event {
                        if let Err(error) = tray::show(tray.app_handle(), position) {
                            let _ = tray.app_handle().state::<Store>().event(&format!("Menú de la bandeja: {error}"));
                        }
                    }
                })
                .build(app)?;
            let cold_shortcut: Option<String> = if cfg!(target_os = "linux") {
                std::env::args().skip_while(|arg| arg != "--shortcut").nth(1)
            } else {
                None
            };
            let setup_complete = app
                .state::<Store>()
                .get::<bool>("setup_complete")
                .unwrap_or(false);
            let reopen_after_update = if cold_shortcut.is_some() {
                false
            } else {
                let flag = app
                    .state::<Store>()
                    .get::<bool>("reopen_settings_after_update")
                    .unwrap_or(false);
                if flag {
                    let _ = app
                        .state::<Store>()
                        .put("reopen_settings_after_update", &false);
                }
                flag
            };
            if reopen_after_update
                || std::env::args().any(|arg| arg == "--settings")
                || !setup_complete
            {
                if let Some(window) = app.get_webview_window("main") {
                    set_webview_visible(&window, true);
                    window.show()?;
                    window.set_focus()?;
                }
            } else if let Some(window) = app.get_webview_window("main") {
                set_webview_visible(&window, false);
                // Started in the tray: Settings is not needed. Release its WebView2 once
                // it has initialised instead of keeping ~55 MB (plus Chromium's GPU
                // process) asleep; `open_settings` rebuilds it on demand.
                let app = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    let _ = tauri::async_runtime::spawn_blocking(move || {
                        let _build = SETTINGS_BUILD.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(window) = app.get_webview_window("main") {
                            if !window.is_visible().unwrap_or(true) && lifecycle::retire(&window) {
                                lifecycle::record("Settings WebView released after starting in the tray");
                            }
                        }
                    })
                    .await;
                });
            }
            if setup_complete {
                if let Some(value) = cold_shortcut {
                    if let Ok(key) = shortcuts::parse(&value) {
                        let app = app.handle().clone();
                        tauri::async_runtime::spawn_blocking(move || {
                            dispatch_shortcut_pressed(&app, key, None);
                        });
                    }
                }
            }
            memory_guard::start(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            permissions::platform_permissions, permissions::platform_request_permission,
            replay::replay_preferences, replay::replay_status, replay::replay_create_folder, replay::replay_save_preferences, replay::replay_save,
            video_trim::video_trim_context, video_trim::video_trim_close, video_trim::video_trim_save,
            tray::tray_menu_state, tray::tray_menu_ready, tray::tray_menu_fit, tray::tray_menu_action,
            updates::updater_status, updates::updater_check, updates::updater_install,
            library::library_state,
            library::library_collect,
            library::library_action,
            library::library_toggle,
            library::library_drag,
            library::library_prepare_drag,
            library::library_pick,
            library::library_window,
            library::library_cursor,
            library_media::library_media_info,
            library_media::library_media_open,
            library_media::library_media_window,
            library_media::library_media_export,
            library_media::library_media_save,
            shortcuts::shortcut_capture,
            screen::screen_preferences,
            screen::screen_escape,
            screen::screen_appearance,
            screen::screen_save_preferences,
            screen::screen_status,
            screen::screen_select,
            screen::screen_monitors,
            screen::screen_start_monitor,
            screen::screen_cancel_selection,
            screen::screen_start,
            screen::screen_select_image,
            screen::screen_selection_kind,
            screen::screen_selection_image,
            screen::screen_selection_frames,
            screen::screen_editor_background,
            screen::screen_frozen_state,
            screen::screen_frozen_ready,
            screen::screen_overlay_ready,
            screen::screen_frame_drag,
            screen::screen_frame_preview,
            screen::screen_resize_region,
            screen_editor::screen_editor_context,
            screen_editor::screen_editor_image,
            screen_editor::screen_editor_sample,
            screen_editor::screen_editor_ready,
            screen_editor::screen_editor_action,
            screen_editor::screen_editor_feedback,
            screen_editor::screen_editor_feedback_get,
            screen_editor::screen_editor_print,
            screen_editor::screen_image_export,
            screen_editor::screen_image_export_binary,
            screen_editor::screen_video_snapshot,
            screen::screen_stop,
            screen::screen_copy,
            screen::screen_reveal,
            screen::screen_pending,
            screen::screen_pending_reveal,
            screen::screen_pending_discard,
            screen::screen_pending_recover,
            onboarding::setup_info,
            open_groq_console,
            shortcuts::save_all_shortcuts,
            library::library_preferences,
            video_transcript::video_transcript_action,
            screen::screen_audio_devices,
            screen::screen_pause,
            screen::screen_cancel,
            screen::screen_restart,
            screen_editor::screen_overlay_layout,
            screen_editor::screen_overlay_customize,
            screen_editor::screen_tools_panel,
            onboarding::complete_setup,
            onboarding::set_startup,
            onboarding::startup_enabled,
            onboarding::validate_key,
            windows_capture_keys::windows_capture_shortcuts,
            windows_capture_keys::save_windows_capture_shortcuts,
            snapshot,
            audio_input_devices,
            local_models,
            local_model_install,
            local_model_cancel,
            local_model_remove,
            local_model_import,
            local_models_scan_hf,
            local_model_import_hf,
            stt_profile_statuses,
            save_stt_profile_key,
            delete_stt_profile_key,
            stt_key_slots,
            add_stt_key,
            remove_stt_key,
            test_stt_profile,
            gpu_health_status,
            gpu_health_reset,
            save_settings,
            dictation_options::dictation_options_get,
            dictation_options::dictation_options_save,
            dictation_options::dictation_options_status,
            dictation_options::dictation_clipboard_recover,
            dictation_options::dictation_copy_last,
            wallpaper::settings_wallpaper_store,
            read_settings,
            read_history,
            save_transcript,
            capture_history::screen_recent,
            capture_history::screen_recent_copy,
            capture_history::screen_recent_reveal,
            save_rules,
            read_rules,
            save_api_key,
            transcribe_file,
            convert::convert_file,
            convert::cancel_file_conversion,
            convert::reveal_file_conversion,
            import_legacy,
            import_groq_key,
            open_settings,
            open_updates,
            settings_window_action,
            open_recording_details,
            copy_text,
            toggle_recorder,
            floating_window::recorder_region,
            floating_window::recorder_size,
            health::ui_heartbeat,
            health::restart_app,
            engine::recording_state,
            engine::recording_action,
            engine::pending_recordings,
            engine::retry_recording,
            engine::copy_recording,
            engine::reveal_recording,
            memory_guard::memory_stats,
            memory_guard::memory_release_idle,
            retention::storage_usage,
            retention::storage_clean_now
        ])
        .on_window_event(|window, event| {
            if window.label() == "main" {
                match event {
                    tauri::WindowEvent::CloseRequested { .. } => remember_settings_geometry(window),
                    // Settings is destroyed on close: once its WebView is gone, trim caches.
                    tauri::WindowEvent::Destroyed => schedule_working_set_trim(window.app_handle().clone()),
                    tauri::WindowEvent::Resized(_) => main_minimized(window, window.is_minimized().unwrap_or(false)),
                    _ => {}
                }
            }
            if window.label() == "tray-menu" {
                if let tauri::WindowEvent::Focused(focused) = event {
                    tray::focus_changed(window.app_handle(), *focused);
                }
                return;
            }
            if window.label().starts_with("video-trim-") {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    if window.app_handle().state::<video_trim::Editors>().busy.load(std::sync::atomic::Ordering::SeqCst) { api.prevent_close(); }
                    else { video_trim::destroyed(window.app_handle(),window.label()); }
                }
                if matches!(event, tauri::WindowEvent::Destroyed) { video_trim::destroyed(window.app_handle(),window.label()); }
                return;
            }
            if window.label() == "main"
                && matches!(
                    event,
                    tauri::WindowEvent::Focused(false)
                        | tauri::WindowEvent::CloseRequested { .. }
                        | tauri::WindowEvent::Destroyed
                )
            {
                let app = window.app_handle().clone();
                tauri::async_runtime::spawn_blocking(move || {
                    if let Err(error) = shortcuts::capture(&app, false) {
                        let _ = app.state::<Store>().event(&error);
                    }
                    sync_hotkeys(&app);
                });
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if !lifecycle::keep_on_close(window.label()) { return; }
                api.prevent_close();
                let _ = window.hide();
                if window.label() == "main" {
                    if let Some(wv) = window.app_handle().get_webview_window("main") {
                        set_webview_visible(&wv, false);
                    }
                }
                if capture_session::selector(window.label()) {
                    let app = window.app_handle().clone();
                    let scope=window.label().to_string();
                    tauri::async_runtime::spawn_blocking(move || {
                        let _ = screen::cancel_selection_for(app,&scope);
                    });
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("No se pudo iniciar Whispera Preview")
        .run(|app, event| {
            #[cfg(not(target_os = "macos"))]
            let _ = app;
            match event {
                #[cfg(target_os = "macos")]
                tauri::RunEvent::Ready if std::env::var("GITHUB_ACTIONS").as_deref()==Ok("true")
                    && std::env::var("WHISPERA_CI_SMOKE").as_deref()==Ok("1")
                    && std::env::args().any(|arg|arg=="--ci-smoke") => {
                    let app=app.clone();
                    std::thread::spawn(move||{
                        std::thread::sleep(std::time::Duration::from_secs(5));
                        println!("WHISPERA_CI_READY");
                        app.exit(0);
                    });
                }
                tauri::RunEvent::ExitRequested { code, api, .. } => {
                    if lifecycle::prevent_implicit_exit(code) {
                        api.prevent_exit();
                        lifecycle::record("Implicit exit prevented; tray app remains active");
                    } else { lifecycle::record(&format!("Explicit exit requested: {code:?}")); }
                }
                tauri::RunEvent::Exit => lifecycle::clean_exit(),
                _ => {}
            }
        });
}
