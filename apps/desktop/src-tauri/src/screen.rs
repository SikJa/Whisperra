//! Local region capture. FFmpeg is a separate bundled executable; no cloud upload.
use crate::storage::{Settings, Store};
use crate::capture_session as session;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Mutex, MutexGuard,
    },
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager, State};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[path = "screen_native_select.rs"]
#[cfg(target_os = "windows")]
mod native_select;

#[derive(Clone, Serialize, Deserialize)]
pub struct Preferences {
    pub audio: String,
    pub hotkey: String,
    #[serde(default = "default_image_hotkey")]
    pub image_hotkey: String,
    #[serde(default = "default_frame_color")]
    pub frame_color: String,
    #[serde(default)]
    pub image_auto_copy: bool,
}
fn default_frame_color() -> String {
    "#ffffff".into()
}
fn default_image_hotkey() -> String {
    "Control+Shift+F10".into()
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            audio: "none".into(),
            hotkey: "Control+Shift+F9".into(),
            image_hotkey: default_image_hotkey(),
            frame_color: default_frame_color(),
            image_auto_copy: false,
        }
    }
}
#[derive(Clone, Default, Serialize)]
pub struct Status {
    pub phase: String,
    pub seconds: f64,
    pub path: String,
    pub error: String,
    pub copied: bool,
    /// Short-lived hint shown by the HUD (for example, the Esc confirmation).
    pub notice: String,
}
pub struct Screen {
    pub secondary: bool,
    pub state: Arc<Mutex<Status>>,
    active: Mutex<Option<Active>>,
    pub gate: Mutex<()>,
    pub kind: Mutex<String>,
    selection_ready: AtomicBool,
    frozen_generation: AtomicU64,
    /// Generation whose native area was already chosen and is being turned into the
    /// editor or the clipboard copy. A repeated capture key must not cancel it.
    selection_committed: AtomicU64,
    frozen_ready: Mutex<std::collections::HashSet<String>>,
    selection_started: Mutex<Option<Instant>>,
    /// Milestones up to submitting the selector's initial paint requests.
    selection_stages: Mutex<Vec<String>>,
    /// Shared so a preview is encoded after the lock is released: both monitors encode at once.
    snapshots: Mutex<std::collections::HashMap<String, std::sync::Arc<crate::screen_capture::FrozenFrame>>>,
}
struct Active {
    directory: PathBuf,
    stop: mpsc::Sender<CaptureControl>,
    thread: std::thread::JoinHandle<()>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum CaptureControl {
    Stop,
    Pause,
    Resume,
    Cancel,
    Reframe(Region),
}
impl Screen {
    pub fn new() -> Self {
        Self {
            secondary: false,
            state: Arc::new(Mutex::new(Status {
                phase: "idle".into(),
                ..Default::default()
            })),
            active: Mutex::new(None),
            gate: Mutex::new(()),
            kind: Mutex::new("video".into()),
            selection_ready: AtomicBool::new(false),
            frozen_generation: AtomicU64::new(0),
            selection_committed: AtomicU64::new(0),
            frozen_ready: Mutex::new(std::collections::HashSet::new()),
            selection_started: Mutex::new(None),
            selection_stages: Mutex::new(Vec::new()),
            snapshots: Mutex::new(std::collections::HashMap::new()),
        }
    }
    pub fn busy(&self) -> bool {
        self.state
            .lock()
            .map(|s| {
                [
                    "selecting",
                    "starting",
                    "editing",
                    "recording",
                    "paused",
                    "pausing",
                    "resuming",
                    "reframing",
                    "cancelling",
                    "saving",
                ]
                .contains(&s.phase.as_str())
            })
            .unwrap_or(true)
    }
}
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Region {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    #[cfg(target_os = "macos")]
    pub display: Option<crate::screen_capture::native::Display>,
}
fn region(
    rect: Rect,
    scale: f64,
    position: tauri::PhysicalPosition<i32>,
    size: tauri::PhysicalSize<u32>,
) -> Result<Region, String> {
    if ![rect.x, rect.y, rect.width, rect.height, scale]
        .iter()
        .all(|v| v.is_finite())
        || scale <= 0.
        || rect.x < 0.
        || rect.y < 0.
        || rect.width < 16.
        || rect.height < 16.
    {
        return Err("Selecciona un area de al menos 16 x 16 pixeles".into());
    }
    let x = (rect.x * scale).round() as u32;
    let y = (rect.y * scale).round() as u32;
    let width = (rect.width * scale).round() as u32;
    let height = (rect.height * scale).round() as u32;
    if x.saturating_add(width) > size.width
        || y.saturating_add(height) > size.height
        || width > 8192
        || height > 8192
    {
        return Err("El area debe estar dentro de una pantalla".into());
    }
    Ok(Region {
        x: position.x + x as i32,
        y: position.y + y as i32,
        width,
        height,
        ..Default::default()
    })
}
#[cfg(any(target_os = "linux", test))]
fn find_in_path(program: &str, path_var: Option<std::ffi::OsString>, fallback: &str) -> PathBuf {
    if let Some(paths) = path_var {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(program);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from(fallback)
}
#[cfg(any(target_os = "linux", test))]
pub(crate) fn linux_ffmpeg() -> PathBuf {
    find_in_path("ffmpeg", std::env::var_os("PATH"), "/usr/bin/ffmpeg")
}
#[cfg(test)]
pub(crate) fn test_ffmpeg() -> PathBuf {
    if cfg!(target_os = "linux") {
        linux_ffmpeg()
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../node_modules/ffmpeg-static")
            .join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" })
    }
}
pub(crate) fn ffmpeg(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    // The static Linux build crashes in its concat demuxer: use the distribution's
    // ffmpeg from PATH (supporting NixOS, Fedora, Flatpak, custom installs and /usr/bin).
    #[cfg(target_os = "linux")]
    {
        let _ = app;
        let path = linux_ffmpeg();
        if !path.is_file() {
            return Err("Falta FFmpeg en el sistema. Instala el paquete ffmpeg.".into());
        }
        return Ok(path);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
        let path = if cfg!(debug_assertions) {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../node_modules/ffmpeg-static").join(name)
        } else {
            app.path()
                .resource_dir()
                .map_err(|e| e.to_string())?
                .join("bin").join(name)
        };
        if !path.is_file() {
            return Err("Falta el motor de video. Ejecuta npm ci antes de compilar.".into());
        }
        Ok(path)
    }
}
/// The bundled FFmpeg is ~80 MB: a cold launch (disk read plus antivirus scan)
/// measured 2.4 s versus 80 ms warm. Load it while the user is still selecting
/// a region or speaking, so the encoder and the upload compressor start warm.
pub(crate) fn warm_encoder(binary: &Path) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let Ok(mut last) = LAST.lock() else { return; };
        if last.is_some_and(|at| at.elapsed() < Duration::from_secs(120)) { return; }
        *last = Some(Instant::now());
    }
    let mut cmd = command(binary);
    cmd.args(["-hide_banner", "-version"]).stdin(Stdio::null()).stderr(Stdio::null());
    std::thread::spawn(move || { let _ = cmd.status(); });
}
pub(crate) fn command(binary: &Path) -> Command {
    let mut cmd = Command::new(binary);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd.stdout(Stdio::null());
    cmd
}
pub(crate) fn place_window(window: &tauri::WebviewWindow, region: Region) -> Result<(), String> {
    #[cfg(not(windows))]
    { crate::screen_capture::native::place(window, region, true) }
    // One SetWindowPos moves and resizes together: separate set_position and set_size
    // calls made the WebView lay out twice and showed the window jumping in between.
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER, SWP_NOOWNERZORDER};
        let hwnd=windows::Win32::Foundation::HWND(window.hwnd().map_err(|e| e.to_string())?.0);
        SetWindowPos(hwnd, None, region.x, region.y, region.width as i32, region.height as i32, SWP_NOACTIVATE|SWP_NOZORDER|SWP_NOOWNERZORDER).map_err(|e| e.to_string())
    }
}
#[cfg(windows)]
pub(crate) fn close_native_select(secondary: bool) {
    native_select::close(secondary);
}
#[cfg(not(windows))]
pub(crate) fn close_native_select(_secondary: bool) {}
#[cfg(windows)]
pub(crate) fn update_native_backdrop(secondary: bool, region: Region) {
    native_select::update_backdrop_rect(secondary, region);
}
#[cfg(not(windows))]
pub(crate) fn update_native_backdrop(_secondary: bool, _region: Region) {}
#[cfg(windows)]
pub(crate) fn native_backdrop_active(secondary: bool) -> bool {
    native_select::is_active(secondary)
}
#[cfg(not(windows))]
pub(crate) fn native_backdrop_active(_secondary: bool) -> bool {
    false
}
#[cfg(windows)]
pub(crate) fn lower_native_backdrop(secondary: bool, hwnd: windows::Win32::Foundation::HWND) {
    native_select::lower_below(secondary, hwnd);
}
fn hide_selectors(app: &tauri::AppHandle, screen: &Screen) {
    close_native_select(screen.secondary);
    screen.selection_ready.store(false, Ordering::SeqCst);
    if let Ok(mut started) = screen.selection_started.lock() { *started = None; }
    let generation = screen.frozen_generation.fetch_add(1, Ordering::SeqCst) + 1;
    if let Ok(mut ready)=screen.frozen_ready.lock(){ready.clear();}
    if let Ok(mut snapshots) = screen.snapshots.lock() { snapshots.clear(); }
    release_escape(app, screen.secondary);
    crate::screen_editor::hide_session(app, screen.secondary);
    for (label, window) in app.webview_windows() {
        if label.starts_with(if screen.secondary {"image-select-"} else {"screen-select-"}) ||
            label.starts_with(if screen.secondary {"image-freeze-"} else {"screen-freeze-"}) {
            let _ = crate::floating_window::click_through(&window, true);
            let _ = session::emit_window(&window,"screen-hide", ());
            if label.contains("-freeze-") {
                // A hidden webview keeps its last frame and shows it again on the next
                // selection: the previous capture's dim would flash for an instant. Let it
                // repaint empty (transparent, the live desktop shows through) before hiding.
                let (app,window)=(app.clone(),window.clone());
                std::thread::spawn(move||{
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    let screen=session::screen(&app,window.label());
                    // A new selection may already be showing this window again.
                    if screen.frozen_generation.load(Ordering::SeqCst) == generation
                        && screen.frozen_ready.lock().map(|r|!r.contains(window.label())).unwrap_or(false)
                    {
                        let _=window.hide();
                    }
                });
            } else {
                let _ = protect(&window);
                let _ = set_frame_region(&window, None);
                let _ = window.hide();
            }
        }
    }
    // Reclaim capture WebView2 RAM while idle; a new capture cancels via generation.
    // 45 s: selector and frozen-frame windows go, the editor is suspended (or destroyed
    // right away in Light mode / low RAM). The main editor goes at 120 s.
    let app_idle = app.clone();
    let secondary = screen.secondary;
    tauri::async_runtime::spawn(async move {
        const SELECTORS_AFTER: Duration = Duration::from_secs(45);
        tokio::time::sleep(SELECTORS_AFTER).await;
        let first = app_idle.clone();
        let pending = tauri::async_runtime::spawn_blocking(move || {
            let screen = session::screen(&first, if secondary { "image-session" } else { "screen" });
            let Ok(_gate) = screen.gate.try_lock() else { return false; };
            if screen.frozen_generation.load(Ordering::SeqCst) != generation || screen.busy() {
                return false;
            }
            crate::screen_editor::detach_tools_owner(&first, secondary);
            for (label, window) in first.webview_windows() {
                if label.starts_with(if secondary { "image-select-" } else { "screen-select-" })
                    || label.starts_with(if secondary { "image-freeze-" } else { "screen-freeze-" })
                {
                    if !window.is_visible().unwrap_or(true) {
                        crate::lifecycle::retire(&window);
                    }
                }
            }
            let lean = crate::memory_guard::lean();
            if secondary || crate::lifecycle::editor_release_after(lean) <= SELECTORS_AFTER {
                crate::screen_editor::destroy_session(&first, secondary);
                false
            } else {
                crate::screen_editor::suspend_session(&first, secondary);
                true
            }
        })
        .await
        .unwrap_or(false);
        if !pending {
            return;
        }
        tokio::time::sleep(crate::lifecycle::editor_release_after(false).saturating_sub(SELECTORS_AFTER)).await;
        let _ = tauri::async_runtime::spawn_blocking(move || {
            let screen = session::screen(&app_idle, if secondary { "image-session" } else { "screen" });
            let Ok(_gate) = screen.gate.try_lock() else { return; };
            if screen.frozen_generation.load(Ordering::SeqCst) != generation || screen.busy() {
                return;
            }
            crate::screen_editor::destroy_session(&app_idle, secondary);
        })
        .await;
    });
}
/// Destroys one hidden capture surface (selector, frozen frame, ink, tools) when its
/// session is idle. Used by the memory guard under pressure and after a renderer crash.
pub(crate) fn release_idle_window(app: &tauri::AppHandle, window: &tauri::WebviewWindow) -> bool {
    let label = window.label().to_string();
    let scope = if label.starts_with("image-") { "image-session" } else { "screen" };
    let screen = session::screen(app, scope);
    let Ok(_gate) = screen.gate.try_lock() else { return false; };
    if screen.busy() || window.is_visible().unwrap_or(true) {
        return false;
    }
    // Detach any Win32 owner relationship from tools before retiring a selector overlay.
    crate::screen_editor::detach_tools_owner_for(app, &label);
    crate::lifecycle::retire(window)
}
fn release_escape(app: &tauri::AppHandle, secondary: bool) {
    let other=session::screen(app,if secondary {"screen"}else{"image-session"});
    if other.busy(){return;}
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let Ok(key) = crate::shortcuts::parse("Escape") else {
        return;
    };
    let store = app.state::<Store>();
    let voice: Settings = store.get("settings").unwrap_or_default();
    let screen: Preferences = store.get("screen_preferences").unwrap_or_default();
    // Preserve a legacy user shortcut if Escape was explicitly configured before.
    if [voice.hotkey, screen.hotkey, screen.image_hotkey]
        .iter()
        .any(|v| crate::shortcuts::parse(v).ok() == Some(key))
    {
        return;
    }
    if app.global_shortcut().is_registered(key) {
        let _ = app.global_shortcut().unregister(key);
    }
}
pub fn escape(app: &tauri::AppHandle) -> Result<(), String> {
    if app.state::<session::ImageCapture>().screen.busy(){return cancel_selection_for(app.clone(), "image-session");}
    let screen = app.state::<Screen>();
    let gate = screen.gate.lock().map_err(|_| "Video ocupado")?;
    // One Esc must never end a recording by accident: the first press asks for
    // a second one within two seconds. The HUD stop button and shortcut still work.
    {
        static ARMED: Mutex<Option<Instant>> = Mutex::new(None);
        const NOTICE: &str = "Apretá Esc otra vez para terminar la grabación";
        let mut state = screen.state.lock().map_err(|_| "Estado ocupado")?;
        if ["recording", "paused", "pausing", "resuming", "reframing"].contains(&state.phase.as_str()) {
            let mut armed = ARMED.lock().map_err(|_| "Video ocupado")?;
            if !armed.is_some_and(|at| at.elapsed() < Duration::from_secs(2)) {
                *armed = Some(Instant::now());
                state.notice = NOTICE.into();
                let status = screen.state.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(2));
                    if let Ok(mut state) = status.lock() { if state.notice == NOTICE { state.notice.clear(); } }
                });
                return Ok(());
            }
            *armed = None;
            state.notice.clear();
        }
    }
    stop_locked(app, &screen, gate)?;
    let mut state = screen.state.lock().map_err(|_| "Estado ocupado")?;
    if ["selecting", "editing"].contains(&state.phase.as_str()) {
        state.phase = "idle".into();
    }
    Ok(())
}
#[tauri::command]
pub async fn screen_escape(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || escape(&app))
        .await
        .map_err(|e| e.to_string())?
}
#[cfg(not(windows))]
pub(crate) fn protect(window: &tauri::WebviewWindow) -> Result<(), String> {
    window.set_content_protected(true).map_err(|e| e.to_string())?;
    crate::screen_capture::native::window_action(window, 0, None)?;
    let label=window.label();
    let base=if label.starts_with("image-"){10}else{0};
    let layer=if label.contains("-freeze-"){0}else if label.ends_with("-ink"){1}else if label.contains("-select-"){2}else if label.ends_with("-tools"){3}else{4};
    crate::screen_capture::native::window_action(window,20+base+layer,None)
}
/// Windows 11 paints a dark accent border around a focused borderless window,
/// even a transparent one. The capture draws its own handles, so remove it.
#[cfg(windows)]
pub(crate) fn hide_border(window: &tauri::WebviewWindow) {
    let Ok(hwnd)=window.hwnd() else {return};
    unsafe {
        let no_border=0xfffffffe_u32; // DWMWA_COLOR_NONE; older Windows ignores it.
        let _=windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(windows::Win32::Foundation::HWND(hwnd.0),
            windows::Win32::Graphics::Dwm::DWMWA_BORDER_COLOR,
            &no_border as *const _ as *const _,std::mem::size_of_val(&no_border) as u32);
    }
}
#[cfg(not(windows))]
pub(crate) fn hide_border(_window: &tauri::WebviewWindow) {}
#[cfg(not(windows))]
pub(crate) fn unprotect(window: &tauri::WebviewWindow) -> Result<(), String> {
    window.set_content_protected(false).map_err(|e| e.to_string())?;
    crate::screen_capture::native::window_action(window, 4, None)
}
#[cfg(windows)]
pub(crate) fn unprotect(window: &tauri::WebviewWindow) -> Result<(), String> {
    window
        .set_content_protected(false)
        .map_err(|e| e.to_string())?;
    hide_border(window);
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_NONE},
    };
    let hwnd = HWND(window.hwnd().map_err(|e| e.to_string())?.0);
    unsafe {
        let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
    }
    Ok(())
}
#[cfg(windows)]
pub(crate) fn protect(window: &tauri::WebviewWindow) -> Result<(), String> {
    window
        .set_content_protected(true)
        .map_err(|e| e.to_string())?;
    // Tao ignores this Win32 call's result. Verify exclusion before displaying
    // the overlay so the border and animation never become part of the video.
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{
            GetWindowDisplayAffinity, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
        },
    };
    let hwnd = HWND(window.hwnd().map_err(|e| e.to_string())?.0);
    hide_border(window);
    let mut affinity = 0;
    unsafe {
        SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)
            .map_err(|e| format!("No se pudo proteger el indicador de captura: {e}"))?;
        GetWindowDisplayAffinity(hwnd, &mut affinity).map_err(|e| e.to_string())?;
    }
    if affinity != WDA_EXCLUDEFROMCAPTURE.0 {
        return Err("Windows no pudo excluir el indicador del video".into());
    }
    Ok(())
}
fn show_indicator(window: &tauri::WebviewWindow, rect: Rect, kind: &str) -> Result<(), String> {
    crate::floating_window::click_through(&window, true)
        .map_err(|e| e.to_string())?;
    window.set_focusable(false).map_err(|e| e.to_string())?;
    // Keep the existing transparent document and window on screen. Navigating
    // and hide/show here caused a full-screen flash between selection and capture.
    session::emit_window(window,"screen-stage", serde_json::json!({"rect":rect,"kind":kind}))
        .map_err(|e| e.to_string())?;
    Ok(())
}
pub fn report_error(app: &tauri::AppHandle, error: String) {
    if let Ok(mut state) = app.state::<Screen>().state.lock() {
        state.error = error.clone();
    }
    let _ = app.state::<Store>().event(&error);
}
#[tauri::command]
pub fn screen_preferences(store: State<Store>) -> Preferences {
    store.get("screen_preferences").unwrap_or_default()
}
#[tauri::command]
pub async fn screen_audio_devices() -> serde_json::Value {
    // Audio endpoint queries can stall on a busy Windows audio service; keep them off
    // the main thread so opening Settings never freezes the UI.
    tauri::async_runtime::spawn_blocking(|| {
        let host = cpal::default_host();
        serde_json::json!({
            "microphone": host.default_input_device().and_then(|device| device.name().ok()),
            "system": host.default_output_device().and_then(|device| device.name().ok()),
        })
    })
    .await
    .unwrap_or_else(|_| serde_json::json!({ "microphone": null, "system": null }))
}
#[tauri::command]
pub fn screen_appearance(store: State<Store>) -> Result<serde_json::Value, String> {
    let settings: Settings = store.get("settings")?;
    let preferences: Preferences = store.get("screen_preferences").unwrap_or_default();
    Ok(
        serde_json::json!({"color":settings.color,"pattern":settings.pattern,"recorderScale":settings.recorder_scale,"frameColor":preferences.frame_color}),
    )
}
#[tauri::command]
pub fn screen_status(app: tauri::AppHandle, window: tauri::WebviewWindow) -> Status {
    let screen=session::screen(&app,window.label());
    let status=screen
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    status
}
#[tauri::command]
pub async fn screen_save_preferences(
    preferences: Preferences,
    app: tauri::AppHandle,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || save_preferences(preferences, app))
        .await
        .map_err(|e| e.to_string())?
}
fn save_preferences(preferences: Preferences, app: tauri::AppHandle) -> Result<(), String> {
    let screen = app.state::<Screen>();
    let _gate = screen.gate.lock().map_err(|_| "Video ocupado")?;
    if busy(&app) {
        return Err("Detene la grabacion antes de cambiar preferencias".into());
    }
    if !["none", "system", "microphone", "both"].contains(&preferences.audio.as_str())
        || preferences.hotkey.is_empty()
        || preferences.hotkey.len() > 80
        || preferences.image_hotkey.is_empty()
        || preferences.image_hotkey.len() > 80
        || !valid_frame_color(&preferences.frame_color)
    {
        return Err("Preferencias de video invalidas".into());
    }
    let key = crate::shortcuts::parse(&preferences.hotkey)?;
    let image_key = crate::shortcuts::parse(&preferences.image_hotkey)?;
    let store = app.state::<Store>();
    let dictation: Settings = store.get("settings")?;
    let voice_key = crate::shortcuts::parse(&dictation.hotkey)?;
    if key == voice_key || image_key == voice_key || key == image_key {
        return Err("Dictado, video y captura necesitan atajos distintos".into());
    }
    let old: Preferences = store.get("screen_preferences").unwrap_or_default();
    let mut added = Vec::new();
    let result = (|| {
        for parsed in [key, image_key] {
            let already_owned = parsed == crate::shortcuts::parse(&old.hotkey).unwrap_or(voice_key)
                || parsed == crate::shortcuts::parse(&old.image_hotkey).unwrap_or(voice_key);
            if !already_owned {
                crate::shortcuts::register_key(&app, parsed)?;
                added.push(parsed);
            }
        }
        store.put("screen_preferences", &preferences)
    })();
    if let Err(error) = result {
        for added_key in added {
            let _ = crate::shortcuts::unregister_key(&app, added_key);
        }
        return Err(error);
    }
    for old_value in [&old.hotkey, &old.image_hotkey] {
        if let Ok(old_key) = crate::shortcuts::parse(old_value) {
            if old_key != key && old_key != image_key && old_key != voice_key {
                let _ = crate::shortcuts::unregister_key(&app, old_key);
            }
        }
    }
    let _ = crate::sync_hotkeys(&app);
    Ok(())
}
fn valid_frame_color(color: &str) -> bool {
    color.len() == 7 && color.starts_with('#') && color[1..].bytes().all(|v| v.is_ascii_hexdigit())
}
pub fn busy(app:&tauri::AppHandle)->bool {
    app.state::<Screen>().busy() || app.state::<session::ImageCapture>().screen.busy()
}
pub fn report_image_error(app:&tauri::AppHandle,error:String) {
    let parallel=app.state::<session::ImageCapture>();
    let target=if parallel.screen.busy() || app.state::<Screen>().active.lock().map(|a|a.is_some()).unwrap_or(false) {"image-session"}else{"screen"};
    if let Ok(mut state)=session::screen(app,target).state.lock(){state.error=error.clone();}
    let _=app.state::<Store>().event(&error);
}
pub fn select(app: &tauri::AppHandle) -> Result<(), String> {
    let screen = app.state::<Screen>();
    let _gate = screen.gate.lock().map_err(|_| "Video ocupado")?;
    cancel_selection_locked(app, &screen)?;
    select_locked(app, &screen, "video", None)
}
/// Presses of the image key closer than this to the previous accepted one are ignored
/// (a bouncing key, or the hook and a global shortcut both reporting the same press).
const IMAGE_PRESS_DEBOUNCE: Duration = Duration::from_millis(150);
/// What a press of the image capture key does, given the current capture state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImagePress {
    /// An image selection is already on screen (or its chosen area is being opened):
    /// the press is a repeat and changes nothing.
    Ignore,
    /// Nothing to keep: close whatever is open (an editor, a video area selection or a
    /// stale selection whose windows are gone) and start a fresh image selection.
    Restart,
}
fn image_press(phase: &str, kind: &str, selector_alive: bool, committed: bool) -> ImagePress {
    if phase == "selecting" && kind == "image" && (selector_alive || committed) {
        ImagePress::Ignore
    } else {
        ImagePress::Restart
    }
}
/// Debounce shared by every image trigger: returns false for a press too close to the
/// previous accepted one, otherwise records `now` and returns true.
fn accept_press(last: &Mutex<Option<Instant>>, now: Instant, window: Duration) -> bool {
    let Ok(mut last) = last.lock() else { return true; };
    if last.is_some_and(|at| now.checked_duration_since(at).is_none_or(|gap| gap < window)) {
        return false;
    }
    *last = Some(now);
    true
}
pub fn select_image(app: &tauri::AppHandle) -> Result<(), String> {
    select_image_with_trace(app, None)
}

pub(crate) fn select_image_with_trace(app: &tauri::AppHandle, press: Option<u64>) -> Result<(), String> {
    static LAST_PRESS: Mutex<Option<Instant>> = Mutex::new(None);
    let entered = Instant::now();
    if let Some(id) = press {
        let _ = app.state::<Store>().event(&format!("Impr Pant #{id}: entrada a select_image"));
    }
    if !accept_press(&LAST_PRESS, entered, IMAGE_PRESS_DEBOUNCE) {
        if let Some(id) = press {
            let _ = app.state::<Store>().event(&format!("Impr Pant #{id}: select_image, debounce compartido"));
        }
        return Ok(());
    }
    let primary=app.state::<Screen>();
    let phase=primary.state.lock().map_err(|_|"Estado ocupado")?.phase.clone();
    let concurrent=app.state::<session::ImageCapture>().screen.busy() ||
        ["starting","recording","paused","pausing","resuming","reframing","saving","cancelling"].contains(&phase.as_str());
    let screen=session::screen(app,if concurrent {"image-session"}else{"screen"});
    let _gate=screen.gate.lock().map_err(|_|"Captura ocupada")?;
    // Decided under the gate: presses queued behind a selection that is still opening
    // see it open and are dropped, instead of tearing it down and freezing again.
    let phase = screen.state.lock().map_err(|_| "Estado ocupado")?.phase.clone();
    let kind = screen.kind.lock().map_err(|_| "Estado ocupado")?.clone();
    let generation = screen.frozen_generation.load(Ordering::SeqCst);
    // The native thread publishes confirmation before marking the selector closed.
    // Read in the opposite order so we can't combine a new close with an old confirmation.
    let selector_alive = native_backdrop_active(screen.secondary);
    let committed = screen.selection_committed.load(Ordering::SeqCst) == generation;
    if image_press(&phase, &kind, selector_alive, committed) == ImagePress::Ignore {
        let _ = app.state::<Store>().event(&format!(
            "Captura imagen: image_press ignorada (hook {press:?}; selector {selector_alive}; confirmada {committed})"
        ));
        return Ok(());
    }
    let result = cancel_selection_locked(app, &screen).and_then(|_| select_locked(app, &screen, "image", press));
    if let Some(id) = press {
        let outcome = if result.is_ok() { "selector iniciado" } else { "error de inicio" };
        let _ = app.state::<Store>().event(&format!("Impr Pant #{id}: select_image, {outcome} a {} ms", entered.elapsed().as_millis()));
    }
    result
}
fn select_locked(app: &tauri::AppHandle, screen: &Screen, kind: &str, _press: Option<u64>) -> Result<(), String> {
    let selection_requested = Instant::now();
    let _updating=crate::updates::work(app)?;
    if screen.busy() {
        let phase = screen.state.lock().map_err(|_| "Estado ocupado")?.phase.clone();
        return Err(format!("Ya hay una grabacion o seleccion de pantalla (estado: {phase})"));
    }
    #[cfg(target_os = "linux")]
    if kind == "video" { crate::screen_capture::native::require_video(app)?; }
    crate::library::hide(app)?;
    if kind != "image" {
        crate::replay::remember_encoder_cache(app);
        let binary = ffmpeg(app)?;
        std::thread::spawn(move || {
            #[cfg(windows)]
            let _ = crate::replay::hardware_encoder(&binary);
            warm_encoder(&binary);
        });
    }
    let monitors = app.available_monitors().map_err(|e| e.to_string())?;
    if monitors.is_empty() {
        return Err("No hay pantallas disponibles".into());
    }
    #[cfg(windows)]
    if kind == "image" || kind == "video" {
        return select_native(app, screen, &monitors, selection_requested, kind == "video", _press);
    }
    // Freeze before activation can dismiss a menu in the target app.
    let snapshots = {
        #[allow(unused_mut)]
        let mut map = std::collections::HashMap::new();
        #[cfg(not(windows))]
        if kind == "image" {
            let mut regions=Vec::new();
            for monitor in monitors.iter() {
                #[cfg(not(windows))]
                let region = crate::screen_capture::native::monitor_region(monitor)?;
                regions.push(region);
            }
            // Freeze every monitor at once: one after another, each waited for its own
            // vsync and copy, a large part of the time before the selector appears.
            let frames=std::thread::scope(|scope| {
                let jobs:Vec<_>=regions.iter().map(|&region| scope.spawn(move || crate::screen_capture::freeze_with_flush(region, false))).collect();
                jobs.into_iter().map(|job| job.join().unwrap_or_else(|_| Err("No se pudo congelar la pantalla".into()))).collect::<Result<Vec<_>,String>>()
            })?;
            for (index, frame) in frames.into_iter().enumerate() {
                let frame=std::sync::Arc::new(frame);
                // Encode the preview while the overlay windows open, not when they ask for it.
                let warm=frame.clone();std::thread::spawn(move||{let _=warm.preview();});
                map.insert(format!("{}select-{index}",if screen.secondary {"image-"}else{"screen-"}), frame);
            }
        }
        map
    };
    hide_selectors(app, screen);
    *screen.selection_started.lock().map_err(|_| "Captura ocupada")? = Some(selection_requested);
    if let Ok(mut stages) = screen.selection_stages.lock() { stages.clear(); }
    selection_stage(screen, "congelado");
    *screen.snapshots.lock().map_err(|_| "Captura ocupada")? = snapshots;
    crate::shortcuts::register(app, "Escape")?;
    screen.selection_ready.store(false, Ordering::SeqCst);
    {
        let mut status = screen.state.lock().map_err(|_| "Estado ocupado")?;
        status.phase = "selecting".into();
        status.error.clear();
    }
    *screen.kind.lock().map_err(|_| "Estado ocupado")? = kind.into();
    let result = (|| {
        for (index, monitor) in monitors.iter().enumerate() {
            let label = format!("{}select-{index}",if screen.secondary {"image-"}else{"screen-"});
            let window = selector_window(app, &label)?;
            set_frame_region(&window, None)?;
            window.set_focusable(true).map_err(|e| e.to_string())?;
            crate::floating_window::click_through(&window, false)
                .map_err(|e| e.to_string())?;
            protect(&window)?;
            #[cfg(windows)]
            let monitor_region = Region {
                x: monitor.position().x,
                y: monitor.position().y,
                width: monitor.size().width,
                height: monitor.size().height,
                ..Default::default()
            };
            #[cfg(windows)]
            place_window(&window, monitor_region)?;
            #[cfg(not(windows))]
            place_window(&window, crate::screen_capture::native::monitor_region(monitor)?)?;
            session::emit_window(&window,"screen-reset", kind)
                .map_err(|e| e.to_string())?;
            if kind=="image" {
                let frozen=selector_window(app,&label.replace("-select-","-freeze-"))?;
                #[cfg(windows)]
                crate::screen_editor::freeze_order(&frozen,false)?;
                frozen.set_focusable(false).map_err(|e|e.to_string())?;
                crate::floating_window::click_through(&frozen, false).map_err(|e|e.to_string())?;
                #[cfg(windows)]
                place_window(&frozen, monitor_region)?;
                #[cfg(not(windows))]
                place_window(&frozen, crate::screen_capture::native::monitor_region(monitor)?)?;
                protect(&frozen)?;
                session::emit_window(&frozen,"screen-frozen-reset",screen.frozen_generation.load(Ordering::SeqCst)).map_err(|e|e.to_string())?;
            }
        }
        screen.selection_ready.store(true, Ordering::SeqCst);
        Ok(())
    })();
    if result.is_err() {
        hide_selectors(app, &screen);
        screen.state.lock().map_err(|_| "Estado ocupado")?.phase = "idle".into();
    } else {
        watch_selection_start(app, screen);
    }
    result
}
/// Win32 selector over a frozen copy of every monitor, for images and video areas.
/// It is ready in tens of milliseconds, where a cold WebView selector took a second.
#[cfg(windows)]
fn select_native(
    app: &tauri::AppHandle,
    screen: &Screen,
    monitors: &[tauri::Monitor],
    selection_requested: Instant,
    video: bool,
    press: Option<u64>,
) -> Result<(), String> {
    let kind = if video { "video" } else { "image" };
    let ink_visible = if !screen.secondary && !video {
        crate::screen_editor::active_overlay_window(app, false)
            .filter(|w| w.is_visible().unwrap_or(false))
    } else {
        None
    };
    let _exclude = ink_visible
        .as_ref()
        .map(|w| {
            w.hwnd().map_err(|e| e.to_string()).and_then(|h| {
                crate::screen_capture::InkExclusion::new(windows::Win32::Foundation::HWND(h.0))
            })
        })
        .transpose()?;
    let flush_dwm = ink_visible.is_some();
    let monitor_meta: Vec<(Region, f64)> = monitors
        .iter()
        .map(|m| {
            (
                Region {
                    x: m.position().x,
                    y: m.position().y,
                    width: m.size().width,
                    height: m.size().height,
                    ..Default::default()
                },
                m.scale_factor(),
            )
        })
        .collect();
    let frames = std::thread::scope(|scope| {
        let jobs: Vec<_> = monitor_meta
            .iter()
            .map(|&(region, _)| {
                scope.spawn(move || crate::screen_capture::freeze_with_flush(region, flush_dwm))
            })
            .collect();
        jobs.into_iter()
            .map(|job| {
                job.join()
                    .unwrap_or_else(|_| Err("No se pudo congelar la pantalla".into()))
            })
            .collect::<Result<Vec<_>, String>>()
    })?;
    let mut snapshots = std::collections::HashMap::with_capacity(frames.len());
    let mut native_monitors = Vec::with_capacity(frames.len());
    for (index, frame) in frames.into_iter().enumerate() {
        let frame = std::sync::Arc::new(frame);
        let scale = monitor_meta.get(index).map(|m| m.1).unwrap_or(1.0);
        native_monitors.push(native_select::MonitorSnapshot {
            index,
            scale,
            frame: frame.clone(),
        });
        snapshots.insert(
            format!("{}select-{index}", if screen.secondary { "image-" } else { "screen-" }),
            frame,
        );
    }
    hide_selectors(app, screen);
    *screen.selection_started.lock().map_err(|_| "Captura ocupada")? = Some(selection_requested);
    if let Ok(mut stages) = screen.selection_stages.lock() {
        stages.clear();
    }
    selection_stage(screen, "congelado");
    // A video only shows the frozen desktop while selecting (the native windows own
    // their copy): do not keep a full-screen frame alive for the whole recording.
    if !video {
        *screen.snapshots.lock().map_err(|_| "Captura ocupada")? = snapshots;
    }
    crate::shortcuts::register(app, "Escape")?;
    screen.selection_ready.store(true, Ordering::SeqCst);
    {
        let mut status = screen.state.lock().map_err(|_| "Estado ocupado")?;
        status.phase = "selecting".into();
        status.error.clear();
    }
    *screen.kind.lock().map_err(|_| "Estado ocupado")? = kind.into();
    let prefs: Preferences = app
        .state::<Store>()
        .get("screen_preferences")
        .unwrap_or_default();
    let generation = screen.frozen_generation.load(Ordering::SeqCst);
    let secondary = screen.secondary;
    let scope_str: &'static str = if secondary { "image-session" } else { "screen" };
    let auto_copy = prefs.image_auto_copy;
    if video {
        return start_native_video_selection(app, screen, native_monitors, monitor_meta, &prefs.frame_color, generation);
    }
    let drag_app = app.clone();
    let on_drag_start = Box::new(move |monitor_index: usize| {
        if !auto_copy {
            let label = format!(
                "{}select-{monitor_index}",
                if secondary { "image-" } else { "screen-" }
            );
            crate::screen_editor::warm(&drag_app, &label);
            let preview_app = drag_app.clone();
            std::thread::spawn(move || {
                let screen = session::screen(&preview_app, scope_str);
                if screen.frozen_generation.load(Ordering::SeqCst) != generation {
                    return;
                }
                let frame = screen
                    .snapshots
                    .lock()
                    .ok()
                    .and_then(|s| s.get(&label).cloned());
                if let Some(frame) = frame {
                    let _ = frame.preview();
                }
            });
        }
    });
    let select_app = app.clone();
    let select_meta = monitor_meta.clone();
    let commit_app = app.clone();
    let on_commit = Box::new(move || {
        // Runs on the native selector thread before it marks its HWNDs closed.
        session::screen(&commit_app, scope_str)
            .selection_committed
            .fetch_max(generation, Ordering::SeqCst);
    });
    let on_select = Box::new(move |monitor_index: usize, physical: Region, _: Instant| {
        finish_native_image_selection(
            select_app,
            secondary,
            generation,
            monitor_index,
            select_meta,
            physical,
            auto_copy,
        );
    });
    let cancel_app = app.clone();
    let on_cancel = Box::new(move || {
        let screen = session::screen(&cancel_app, scope_str);
        let Ok(_gate) = screen.gate.lock() else { return; };
        if screen.frozen_generation.load(Ordering::SeqCst) != generation {
            return;
        }
        let _ = cancel_selection_locked(&cancel_app, &screen);
    });
    let on_resize: Box<dyn Fn(native_select::ResizeEvent) + Send> = if auto_copy {
        Box::new(|_| {})
    } else {
        let (send, receive) = mpsc::channel();
        let resize_app = app.clone();
        let spawn = std::thread::Builder::new().name("whispera-native-resize".into()).spawn(move || {
            use native_select::ResizeEvent;
            let mut active_drag = None;
            let resize_state = |visible: bool| {
                let screen = session::screen(&resize_app, scope_str);
                let Ok(_gate) = screen.gate.lock() else { return; };
                if screen.frozen_generation.load(Ordering::SeqCst) == generation {
                    crate::screen_editor::native_resize_state(&resize_app, scope_str, !visible);
                }
            };
            // Native mouse messages are queued by a single producer. Geometry
            // and window visibility are applied in that same order.
            while let Ok(event) = receive.recv() {
                match event {
                    ResizeEvent::Begin(id) => {
                        active_drag = Some(id);
                        resize_state(false);
                    }
                    ResizeEvent::End(id, result) if active_drag == Some(id) => {
                        active_drag = None;
                        if let Some((monitor_index, physical)) = result {
                            finish_native_image_resize(
                                &resize_app, secondary, generation, monitor_index, &monitor_meta, physical,
                            );
                        } else {
                            resize_state(true);
                        }
                    }
                    ResizeEvent::End(..) => {}
                }
            }
        });
        if let Err(error) = spawn {
            hide_selectors(app, screen);
            screen.state.lock().map_err(|_| "Estado ocupado")?.phase = "idle".into();
            return Err(error.to_string());
        }
        Box::new(move |event| { let _ = send.send(event); })
    };
    let callbacks = native_select::Callbacks {
        on_drag_start,
        on_commit,
        on_select,
        on_cancel,
        on_resize,
    };
    if let Err(err) = native_select::start(
        app,
        secondary,
        native_monitors,
        &prefs.frame_color,
        auto_copy,
        false,
        callbacks,
    ) {
        hide_selectors(app, screen);
        screen.state.lock().map_err(|_| "Estado ocupado")?.phase = "idle".into();
        return Err(err);
    }
    log_native_selector_ready(app, screen, press);
    // Warm the editor while the user selects the area.
    if !auto_copy {
        crate::screen_editor::warm(app, scope_str);
    }
    Ok(())
}
#[cfg(windows)]
fn log_native_selector_ready(app: &tauri::AppHandle, screen: &Screen, press: Option<u64>) {
    if let Some(started) = screen
        .selection_started
        .lock()
        .ok()
        .and_then(|mut started| started.take())
    {
        let stages = screen
            .selection_stages
            .lock()
            .map(|mut s| std::mem::take(&mut *s).join(", "))
            .unwrap_or_default();
        let elapsed = started.elapsed().as_millis();
        let trigger = press.map_or_else(String::new, |id| format!(" (Impr Pant #{id})"));
        let _ = app.state::<Store>().event(&format!(
            "Selector nativo{trigger}: pintado GDI inicial a {elapsed} ms desde la solicitud ({stages})"
        ));
    }
}
/// Countdown between the selected video area and its first recorded frame.
#[cfg(windows)]
const VIDEO_COUNTDOWN: Duration = Duration::from_millis(1500);
/// Video areas use the same native selector as images. On release its windows close,
/// the encoder starts at once behind a native 3-2-1 card, and the existing WebView
/// frame (move/resize), ink and tools are attached while the countdown runs.
#[cfg(windows)]
fn start_native_video_selection(
    app: &tauri::AppHandle,
    screen: &Screen,
    native_monitors: Vec<native_select::MonitorSnapshot>,
    monitor_meta: Vec<(Region, f64)>,
    frame_color: &str,
    generation: u64,
) -> Result<(), String> {
    let pointer = {
        let mut point = windows::Win32::Foundation::POINT::default();
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point) };
        monitor_meta
            .iter()
            .position(|(m, _)| point.x >= m.x && point.y >= m.y && point.x < m.x + m.width as i32 && point.y < m.y + m.height as i32)
            .unwrap_or(0)
    };
    let drag_app = app.clone();
    let on_drag_start = Box::new(move |monitor_index: usize| {
        if monitor_index != pointer {
            prepare_frame_window(&drag_app, monitor_index, generation);
        }
    });
    let select_app = app.clone();
    let select_meta = monitor_meta.clone();
    let on_select = Box::new(move |monitor_index: usize, physical: Region, confirmed_at: Instant| {
        finish_native_video_selection(select_app, generation, monitor_index, select_meta, physical, confirmed_at);
    });
    let cancel_app = app.clone();
    let on_cancel = Box::new(move || {
        let screen = cancel_app.state::<Screen>();
        let Ok(_gate) = screen.gate.lock() else { return; };
        if screen.frozen_generation.load(Ordering::SeqCst) != generation {
            return;
        }
        let _ = cancel_selection_locked(&cancel_app, &screen);
    });
    let callbacks = native_select::Callbacks {
        on_drag_start,
        on_commit: Box::new(|| {}),
        on_select,
        on_cancel,
        on_resize: Box::new(|_| {}),
    };
    if let Err(err) = native_select::start(app, false, native_monitors, frame_color, true, true, callbacks) {
        hide_selectors(app, screen);
        screen.state.lock().map_err(|_| "Estado ocupado")?.phase = "idle".into();
        return Err(err);
    }
    log_native_selector_ready(app, screen, None);
    // The frame and editor WebViews are created while the user drags (about a second
    // when cold), never on the path of the selector or of the recording itself.
    prepare_frame_window(app, pointer, generation);
    crate::screen_editor::warm(app, "screen");
    Ok(())
}
#[cfg(windows)]
fn prepare_frame_window(app: &tauri::AppHandle, monitor_index: usize, generation: u64) {
    let app = app.clone();
    std::thread::spawn(move || {
        if app.state::<Screen>().frozen_generation.load(Ordering::SeqCst) != generation {
            return;
        }
        if let Err(error) = selector_window(&app, &format!("screen-select-{monitor_index}")) {
            let _ = app.state::<Store>().event(&format!("Preparacion del marco de video: {error}"));
        }
    });
}
#[cfg(windows)]
fn finish_native_video_selection(
    app: tauri::AppHandle,
    generation: u64,
    monitor_index: usize,
    monitor_meta: Vec<(Region, f64)>,
    physical: Region,
    confirmed_at: Instant,
) {
    let screen = app.state::<Screen>();
    let current = |screen: &Screen| screen.frozen_generation.load(Ordering::SeqCst) == generation;
    let started = (|| -> Result<Option<(Rect, Region, Region, f64)>, String> {
        let _gate = screen.gate.lock().map_err(|_| "Video ocupado")?;
        if !current(&screen) || screen.state.lock().map_err(|_| "Estado ocupado")?.phase != "selecting" {
            return Ok(None);
        }
        let &(monitor, raw_scale) = monitor_meta.get(monitor_index).ok_or("Monitor de captura no disponible")?;
        let scale = if raw_scale.is_finite() && raw_scale > 0. { raw_scale } else { 1.0 };
        let rect = Rect {
            x: (physical.x - monitor.x) as f64 / scale,
            y: (physical.y - monitor.y) as f64 / scale,
            width: physical.width as f64 / scale,
            height: physical.height as f64 / scale,
        };
        // Same validation and rounding as an area chosen in the WebView selector.
        let region = region(
            rect,
            scale,
            tauri::PhysicalPosition::new(monitor.x, monitor.y),
            tauri::PhysicalSize::new(monitor.width, monitor.height),
        )?;
        let gate = StartGate::after(VIDEO_COUNTDOWN);
        start_video_capture(&app, &screen, region, Some(gate), confirmed_at)?;
        let cancel_app = app.clone();
        let cancel = Box::new(move || {
            let screen = cancel_app.state::<Screen>();
            if screen.frozen_generation.load(Ordering::SeqCst) == generation {
                if let Err(error) = stop(&cancel_app) {
                    report_error(&cancel_app, error);
                }
            }
        });
        if let Err(error) = native_select::countdown::show(&app, false, region, scale, gate.at, cancel) {
            // Only the card failed: the recording still starts when the countdown ends.
            let _ = app.state::<Store>().event(&error);
        }
        Ok(Some((rect, region, monitor, scale)))
    })();
    let (rect, region, monitor, scale) = match started {
        Ok(Some(value)) => value,
        Ok(None) => return,
        Err(error) => {
            if let Ok(_gate) = screen.gate.lock() {
                if current(&screen) {
                    hide_selectors(&app, &screen);
                    if let Ok(mut status) = screen.state.lock() {
                        status.phase = "idle".into();
                    }
                    report_error(&app, error);
                }
            }
            return;
        }
    };
    // Prepared outside the gate: a cold WebView takes about a second, and Escape or the
    // shortcut must still be able to cancel the countdown meanwhile.
    let label = format!("screen-select-{monitor_index}");
    let window = selector_window(&app, &label);
    let tools = crate::screen_editor::prepare(&app, "screen");
    let Ok(_gate) = screen.gate.lock() else { return; };
    if !current(&screen) {
        return; // Cancelled or finished meanwhile; hide_selectors already cleaned up.
    }
    let attached = (|| -> Result<(), String> {
        let window = window?;
        tools?;
        // Placed first: the window takes the target monitor's DPI before its ring is cut.
        place_window(&window, monitor)?;
        show_indicator(&window, rect, "video")?;
        crate::screen_editor::open_video_native(&app, &window, monitor, scale, rect, region)?;
        // Shown without activation while keeping tao's WindowFlags::VISIBLE in sync:
        // bypassing window.show() with raw ShowWindow(SW_SHOWNOACTIVATE) left tao
        // thinking the window was hidden, causing any subsequent set_focusable or
        // set_ignore_cursor_events (e.g. clicking a drawing tool) to SW_HIDE it!
        // Setting set_focusable(false) first guarantees WS_EX_NOACTIVATE is active
        // before show(), so the app being recorded keeps keyboard focus.
        let shown = window.clone();
        window
            .run_on_main_thread(move || {
                let _ = shown.set_focusable(false);
                let _ = shown.show();
                let _ = crate::screen_editor::raise_window(&shown);
            })
            .map_err(|e| e.to_string())?;
        crate::screen_editor::raise_controls(&app);
        Ok(())
    })();
    if let Err(error) = attached {
        abort_video_start(&app, &screen, error);
    }
}
#[cfg(windows)]
fn finish_native_image_selection(
    app: tauri::AppHandle,
    secondary: bool,
    generation: u64,
    monitor_index: usize,
    monitor_meta: Vec<(Region, f64)>,
    physical: Region,
    auto_copy: bool,
) {
    let scope = if secondary { "image-session" } else { "screen" };
    let screen = session::screen(&app, scope);
    let Ok(_gate) = screen.gate.lock() else { return; };
    if screen.frozen_generation.load(Ordering::SeqCst) != generation {
        return;
    }
    let selecting = screen
        .state
        .lock()
        .map(|s| s.phase == "selecting")
        .unwrap_or(false);
    if !selecting {
        return;
    }
    let source_label = format!(
        "{}select-{monitor_index}",
        if secondary { "image-" } else { "screen-" }
    );
    let Some(&(monitor, raw_scale)) = monitor_meta.get(monitor_index) else {
        hide_selectors(&app, &screen);
        if let Ok(mut s) = screen.state.lock() {
            s.phase = "error".into();
        }
        report_image_error(&app, "Monitor de captura no disponible".into());
        return;
    };
    let scale = if raw_scale.is_finite() && raw_scale > 0. {
        raw_scale
    } else {
        1.0
    };
    let rect = Rect {
        x: (physical.x - monitor.x) as f64 / scale,
        y: (physical.y - monitor.y) as f64 / scale,
        width: physical.width as f64 / scale,
        height: physical.height as f64 / scale,
    };
    let editor_started = Instant::now();
    let frame = screen
        .snapshots
        .lock()
        .map_err(|_| "Captura ocupada".to_owned())
        .and_then(|snapshots| {
            snapshots.get(&source_label).cloned()
                .ok_or_else(|| "La imagen de seleccion ya no esta disponible".to_owned())
        });
    let rgba = match frame.and_then(|frame| frame.crop_rgba(physical)) {
        Ok(rgba) => rgba,
        Err(error) => {
            hide_selectors(&app, &screen);
            if let Ok(mut s) = screen.state.lock() {
                s.phase = "error".into();
            }
            report_image_error(&app, error);
            return;
        }
    };
    let _ = app.state::<Store>().event(&format!(
        "Captura imagen: recorte preparado en {} ms",
        editor_started.elapsed().as_millis()
    ));
    if let Ok(mut s) = screen.state.lock() {
        s.phase = "editing".into();
    }
    if auto_copy {
        match crate::screen_editor::copy_immediately_native_rgba(
            &app,
            &source_label,
            monitor,
            scale,
            rect,
            physical,
            rgba,
        ) {
            Ok(true) => {
                hide_selectors(&app, &screen);
                if let Ok(mut s) = screen.state.lock() {
                    *s = Status {
                        phase: "idle".into(),
                        copied: true,
                        ..Default::default()
                    };
                }
            }
            Ok(false) => {}
            Err(error) => {
                hide_selectors(&app, &screen);
                if let Ok(mut s) = screen.state.lock() {
                    s.phase = "error".into();
                }
                report_image_error(&app, error);
            }
        }
        return;
    }
    if let Err(error) = crate::screen_editor::open_native_rgba(
        &app,
        &source_label,
        monitor,
        scale,
        rect,
        physical,
        rgba,
    ) {
        hide_selectors(&app, &screen);
        if let Ok(mut s) = screen.state.lock() {
            s.phase = "error".into();
        }
        report_image_error(&app, error);
    }
}
#[cfg(windows)]
fn finish_native_image_resize(
    app: &tauri::AppHandle,
    secondary: bool,
    generation: u64,
    monitor_index: usize,
    monitor_meta: &[(Region, f64)],
    physical: Region,
) {
    let scope = if secondary { "image-session" } else { "screen" };
    let screen = session::screen(app, scope);
    let Ok(_gate) = screen.gate.lock() else { return; };
    if screen.frozen_generation.load(Ordering::SeqCst) != generation {
        return;
    }
    let editing = screen
        .state
        .lock()
        .map(|s| s.phase == "editing")
        .unwrap_or(false);
    let source_label = format!(
        "{}select-{monitor_index}",
        if secondary { "image-" } else { "screen-" }
    );
    if !editing {
        crate::screen_editor::native_resize_state(app, &source_label, false);
        return;
    }
    let Some(&(monitor, raw_scale)) = monitor_meta.get(monitor_index) else {
        crate::screen_editor::native_resize_state(app, &source_label, false);
        return;
    };
    let scale = if raw_scale.is_finite() && raw_scale > 0. {
        raw_scale
    } else {
        1.0
    };
    let rect = Rect {
        x: (physical.x - monitor.x) as f64 / scale,
        y: (physical.y - monitor.y) as f64 / scale,
        width: physical.width as f64 / scale,
        height: physical.height as f64 / scale,
    };
    let rgba = {
        let Ok(snapshots) = screen.snapshots.lock() else {
            crate::screen_editor::native_resize_state(app, &source_label, false);
            return;
        };
        let Some(frame) = snapshots.get(&source_label) else {
            crate::screen_editor::native_resize_state(app, &source_label, false);
            return;
        };
        match frame.crop_rgba(physical) {
            Ok(rgba) => rgba,
            Err(_) => {
                crate::screen_editor::native_resize_state(app, &source_label, false);
                return;
            }
        }
    };
    if let Err(error) = crate::screen_editor::resize_native_rgba(
        app,
        &source_label,
        rect,
        physical,
        rgba,
    ) {
        crate::screen_editor::native_resize_state(app, &source_label, false);
        let _ = app.state::<Store>().event(&format!("Reencuadre de captura: {error}"));
    }
}
fn watch_selection_start(app: &tauri::AppHandle, screen: &Screen) {
    let app = app.clone();
    let secondary = screen.secondary;
    let generation = screen.frozen_generation.load(Ordering::SeqCst);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(12)).await;
        let _ = tauri::async_runtime::spawn_blocking(move || {
            let screen = session::screen(&app, if secondary { "image-session" } else { "screen" });
            let Ok(_gate) = screen.gate.lock() else { return; };
            if screen.frozen_generation.load(Ordering::SeqCst) != generation { return; }
            let pending = screen.selection_started.lock().map(|s| s.is_some()).unwrap_or(false);
            let selecting = screen.state.lock().map(|s| s.phase == "selecting").unwrap_or(false);
            if pending && selecting {
                let _ = cancel_selection_locked(&app, &screen);
                let message = "El selector no termino de cargar en 12 segundos; se libero la pantalla. Podes volver a intentar la captura.";
                if let Ok(mut status) = screen.state.lock() { status.error = message.into(); }
                let _ = app.state::<Store>().event(message);
            }
        }).await;
    });
}
pub(crate) fn ensure_overlay_window(app: &tauri::AppHandle, label: &str) -> Result<tauri::WebviewWindow, String> {
    selector_window(app, label)
}
fn selector_window(app: &tauri::AppHandle, label: &str) -> Result<tauri::WebviewWindow, String> {
    // A frame window may be prepared in the background while the selection finishes:
    // only one of them creates it, the other gets the same window.
    static CREATING: Mutex<()> = Mutex::new(());
    let _creating = CREATING.lock().map_err(|_| "Captura ocupada")?;
    // A window being destroyed for idleness is waited out and rebuilt, never reused.
    Ok(match crate::lifecycle::usable(app, label) {
                Some(w) => w,
                None => {
                    let frozen = session::frozen_source(label).is_some();
                    let window = tauri::WebviewWindowBuilder::new(
                        app,
                        label,
                        tauri::WebviewUrl::App(if frozen {"overlay.html?view=screen-freeze"}else{"overlay.html?view=screen-select"}.into()),
                    )
                    .title("Seleccionar area · Whispera")
                    .transparent(true)
                    .background_color(tauri::window::Color(0, 0, 0, 0))
                    .content_protected(true)
                    .decorations(false)
                    .shadow(false)
                    .always_on_top(true)
                    .skip_taskbar(true)
                    .resizable(false)
                    .visible(false)
                    .focused(false)
                    .build()
                    .map_err(|e| e.to_string())?;
                    mark_capture_tool_window(&window);
                    crate::memory_guard::watch_renderer(&window);
                    if !frozen {
                        let app = app.clone();
                        window.on_window_event(move |event| {
                            if matches!(event, tauri::WindowEvent::Focused(true)) {
                                crate::screen_editor::raise_controls(&app);
                            }
                        });
                    }
                    window
                }
    })
}
/// Records how long after the shortcut a selection milestone happened (ms).
fn selection_stage(screen: &Screen, name: &str) {
    let Some(started) = screen.selection_started.lock().ok().and_then(|s| *s) else { return; };
    if let Ok(mut stages) = screen.selection_stages.lock() {
        stages.push(format!("{name} {}", started.elapsed().as_millis()));
    }
}
#[tauri::command]
pub async fn screen_select(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || select(&app))
        .await
        .map_err(|e| e.to_string())?
}
/// Windows reports monitors as "\\.\DISPLAY1"; the picker shows the EDID name ("TV", "S19B150").
#[cfg(windows)]
fn monitor_names() -> std::collections::HashMap<String, String> {
    use windows::Win32::Devices::Display::*;
    let mut names = std::collections::HashMap::new();
    unsafe {
        let (mut paths, mut modes) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes).is_err() { return names; }
        let mut path_info = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode_info = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut paths, path_info.as_mut_ptr(), &mut modes, mode_info.as_mut_ptr(), None).is_err() { return names; }
        let text = |wide: &[u16]| String::from_utf16_lossy(&wide[..wide.iter().position(|c| *c == 0).unwrap_or(wide.len())]);
        for path in &path_info[..paths as usize] {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            source.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            source.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            source.header.adapterId = path.sourceInfo.adapterId;
            source.header.id = path.sourceInfo.id;
            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            target.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            target.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
            target.header.adapterId = path.targetInfo.adapterId;
            target.header.id = path.targetInfo.id;
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0 || DisplayConfigGetDeviceInfo(&mut target.header) != 0 { continue; }
            let friendly = text(&target.monitorFriendlyDeviceName);
            if !friendly.trim().is_empty() { names.insert(text(&source.viewGdiDeviceName), friendly); }
        }
    }
    names
}
#[tauri::command]
pub fn screen_monitors(app: tauri::AppHandle) -> Result<Vec<serde_json::Value>, String> {
    #[cfg(windows)]
    let names = monitor_names();
    let primary = app.primary_monitor().ok().flatten().map(|m| *m.position());
    Ok(app.available_monitors().map_err(|e|e.to_string())?.iter().enumerate().map(|(index,m)| {
        #[cfg(windows)]
        let name = m.name().map(|n| names.get(n).cloned().unwrap_or_else(|| n.clone()));
        #[cfg(not(windows))]
        let name = m.name().cloned();
        serde_json::json!({"index":index,"name":name,"x":m.position().x,"y":m.position().y,"width":m.size().width,"height":m.size().height,"primary":primary==Some(*m.position())})
    }).collect())
}
#[tauri::command]
pub async fn screen_start_monitor(app: tauri::AppHandle, index: usize) -> Result<(), String> {
    if *app.state::<Screen>().kind.lock().map_err(|_|"Captura ocupada")? != "video" {return Err("Abri primero la seleccion de video".into());}
    let monitor=app.available_monitors().map_err(|e|e.to_string())?.into_iter().nth(index).ok_or("La pantalla ya no esta disponible")?;
    let window=app.get_webview_window(&format!("screen-select-{index}")).ok_or("Abri primero la seleccion de video")?;
    if window.inner_position().map_err(|e|e.to_string())? != *monitor.position() || window.inner_size().map_err(|e|e.to_string())? != *monitor.size() {
        return Err("Cambio la configuracion de pantallas. Volve a abrir la seleccion.".into());
    }
    let size=window.inner_size().map_err(|e|e.to_string())?;
    let scale=window.scale_factor().map_err(|e|e.to_string())?;
    screen_start(app,window,Rect{x:0.,y:0.,width:size.width as f64/scale,height:size.height as f64/scale}).await
}
/// The selector is clipped to its edge ring after selection, so the frozen desktop
/// below draws the dim around the capture instead.
pub(crate) fn frozen_dim(window:&tauri::WebviewWindow,rect:Option<Rect>,moving:bool) {
    if let Some(frozen)=window.app_handle().get_webview_window(&window.label().replace("-select-","-freeze-")) {
        let _=session::emit_window(&frozen,"screen-frozen-dim",rect.map(|r|serde_json::json!({"x":r.x,"y":r.y,"width":r.width,"height":r.height,"moving":moving})));
    }
}
/// The image window keeps the committed area until release; tell it which part of
/// itself the frame now covers (None: all of it), so it can dim the rest.
fn ink_crop(_app:&tauri::AppHandle,window:&tauri::WebviewWindow,ctx:&crate::screen_editor::Context,rect:Option<Rect>) {
    if ctx.kind!="image" {return;}
    let crop=rect.map(|r|Rect{x:r.x-ctx.rect.x,y:r.y-ctx.rect.y,width:r.width,height:r.height});
    let _=session::emit_window(window,"screen-ink-crop",crop);
}
#[cfg(any(windows, test))]
fn capture_tool_style(style: u32) -> u32 {
    // Preserve WS_VISIBLE (0x10000000) so tao's show()/hide() keeps controlling visibility,
    // force WS_POPUP (0x80000000) | WS_CLIPSIBLINGS | WS_CLIPCHILDREN (0x06000000), and strip
    // WS_CAPTION / WS_THICKFRAME / WS_SYSMENU / WS_MINIMIZEBOX / WS_MAXIMIZEBOX so Windows
    // can never fall back to painting a classic/XP titlebar when SetWindowRgn or focus changes.
    (style & 0x1000_0000) | 0x8000_0000 | 0x0600_0000
}
#[cfg(any(windows, test))]
fn capture_tool_exstyle(exstyle: u32) -> u32 {
    // Strip WS_EX_APPWINDOW (0x40000), WS_EX_WINDOWEDGE (0x100) and WS_EX_CLIENTEDGE (0x200),
    // and force WS_EX_TOOLWINDOW (0x80) so Windows 11 never treats a full-monitor capture overlay
    // as a fullscreen app (which demotes Shell_TrayWnd) and never paints non-client borders.
    // Preserves WS_EX_TOPMOST, WS_EX_NOACTIVATE, WS_EX_LAYERED, WS_EX_TRANSPARENT.
    (exstyle & !(0x0004_0000 | 0x0000_0100 | 0x0000_0200)) | 0x0000_0080
}
#[cfg(windows)]
const CAPTURE_TOOL_STYLE_GUARD: usize = 0x57435453;
#[cfg(windows)]
unsafe extern "system" fn capture_tool_style_guard(
    hwnd: windows::Win32::Foundation::HWND,
    message: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    id: usize,
    _data: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::{
        Foundation::{LPARAM, LRESULT},
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass},
            WindowsAndMessaging::{
                GWL_EXSTYLE, GWL_STYLE, STYLESTRUCT, WM_NCACTIVATE, WM_NCDESTROY, WM_NCPAINT,
                WM_STYLECHANGING,
            },
        },
    };
    // Undocumented messages the themed DefWindowProc sends to redraw the caption and frame
    // of a window that still has WS_CAPTION (tao keeps it on undecorated windows). They
    // painted the classic "Seleccionar area · Whispera" bar over the overlay once it got
    // activated with a window region set; frameless windows (Chromium) swallow them too.
    const WM_NCUAHDRAWCAPTION: u32 = 0x00AE;
    const WM_NCUAHDRAWFRAME: u32 = 0x00AF;
    if message == WM_NCPAINT || message == WM_NCUAHDRAWCAPTION || message == WM_NCUAHDRAWFRAME {
        return LRESULT(0);
    }
    if message == WM_NCACTIVATE {
        // Keep tao's active-focus tracking, while telling DefWindowProc not to paint a frame.
        return DefSubclassProc(hwnd, message, wparam, LPARAM(-1));
    }
    if message == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(capture_tool_style_guard), id);
    }
    let result = DefSubclassProc(hwnd, message, wparam, lparam);
    if message == WM_STYLECHANGING && lparam.0 != 0 {
        let styles = &mut *(lparam.0 as *mut STYLESTRUCT);
        match wparam.0 as i32 {
            index if index == GWL_STYLE.0 => styles.styleNew = capture_tool_style(styles.styleNew),
            index if index == GWL_EXSTYLE.0 => styles.styleNew = capture_tool_exstyle(styles.styleNew),
            _ => {}
        }
    }
    result
}
#[cfg(windows)]
fn apply_capture_tool_styles(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::{
        Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_NCRENDERING_POLICY, DWMWA_SYSTEMBACKDROP_TYPE},
        UI::{
            Shell::SetWindowSubclass,
            WindowsAndMessaging::{
                GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, GWL_STYLE,
                SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOOWNERZORDER,
                SWP_NOZORDER,
            },
        },
    };
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(capture_tool_style_guard), CAPTURE_TOOL_STYLE_GUARD, 0);
        let cur_style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let next_style = capture_tool_style(cur_style);
        let cur_ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let next_ex = capture_tool_exstyle(cur_ex);
        if next_style != cur_style {
            let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, next_style as isize);
        }
        if next_ex != cur_ex {
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_ex as isize);
        }
        let disabled = 1u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            (&disabled as *const u32).cast(),
            4,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&disabled as *const u32).cast(),
            4,
        );
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
        );
    }
}
/// Marks a capture overlay or tools window as a borderless `WS_POPUP | WS_EX_TOOLWINDOW`
/// (stripping `WS_CAPTION` / `WS_EX_APPWINDOW` and suppressing non-client painting even when
/// `tao` rewrites styles on focus/visibility updates) so fullscreen captures never demote the
/// Windows taskbar and Windows never paints a classic titlebar over the overlay.
pub(crate) fn mark_capture_tool_window(window: &tauri::WebviewWindow) {
    #[cfg(windows)]
    {
        let clone = window.clone();
        let _ = window.run_on_main_thread(move || {
            if let Ok(raw) = clone.hwnd() {
                apply_capture_tool_styles(windows::Win32::Foundation::HWND(raw.0));
            }
        });
    }
    #[cfg(not(windows))]
    {
        let _ = window;
    }
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct RingGeometry {
    outer: (i32, i32, i32, i32),
    inner: Option<(i32, i32, i32, i32)>,
    round_radius: i32,
    handles: Vec<(i32, i32, i32, i32)>,
}

/// Computes the physical-pixel hit/paint region for a resting video overlay ring.
/// - Interior edges (away from monitor bounds) use an 8 px ring around the frame so
///   the blue border, `.capture-frame-move`, and edge handles are all interactive.
/// - Edges touching the monitor boundary (e.g. fullscreen) use a thin 4 px inset strip
///   for the visible blue border (never blocking the taskbar or scrollbars) plus 18x18 px
///   squares for all 8 visible resize handles so fullscreen recordings remain resizable.
#[cfg(any(windows, test))]
fn ring_region_parts(rect: Rect, monitor_logical: (f64, f64), dpi: f64) -> RingGeometry {
    let dpi = if dpi.is_finite() && dpi > 0. { dpi } else { 1. };
    let (mon_w, mon_h) = monitor_logical;
    let has_mon = mon_w.is_finite() && mon_h.is_finite() && mon_w >= 16. && mon_h >= 16.;
    let touch_left = has_mon && rect.x < 3.0;
    let touch_top = has_mon && rect.y < 3.0;
    let touch_right = has_mon && rect.x + rect.width > mon_w - 3.0;
    let touch_bottom = has_mon && rect.y + rect.height > mon_h - 3.0;
    let touch_any = touch_left || touch_top || touch_right || touch_bottom;

    let edge = 8.0;
    let thin = 4.0;
    let outer_l = if touch_left { 0.0 } else { rect.x - edge };
    let outer_t = if touch_top { 0.0 } else { rect.y - edge };
    let outer_r = if touch_right { mon_w } else { rect.x + rect.width + edge };
    let outer_b = if touch_bottom { mon_h } else { rect.y + rect.height + edge };

    let inner_l = if touch_left { thin } else { rect.x + edge };
    let inner_t = if touch_top { thin } else { rect.y + edge };
    let inner_r = if touch_right { mon_w - thin } else { rect.x + rect.width - edge };
    let inner_b = if touch_bottom { mon_h - thin } else { rect.y + rect.height - edge };

    let outer = (
        (outer_l * dpi).floor() as i32,
        (outer_t * dpi).floor() as i32,
        (outer_r * dpi).ceil() as i32,
        (outer_b * dpi).ceil() as i32,
    );
    let inner_phys = (
        (inner_l * dpi).ceil() as i32,
        (inner_t * dpi).ceil() as i32,
        (inner_r * dpi).floor() as i32,
        (inner_b * dpi).floor() as i32,
    );
    let inner = (inner_phys.0 < inner_phys.2 && inner_phys.1 < inner_phys.3).then_some(inner_phys);

    let handles = if touch_any {
        let half = 9.0;
        let x_w = if touch_left { 8.0 } else { rect.x };
        let x_e = if touch_right { mon_w - 8.0 } else { rect.x + rect.width };
        let x_c = rect.x + rect.width / 2.0;
        let y_n = if touch_top { 8.0 } else { rect.y };
        let y_s = if touch_bottom { mon_h - 8.0 } else { rect.y + rect.height };
        let y_c = rect.y + rect.height / 2.0;
        [
            (x_w, y_n),
            (x_c, y_n),
            (x_e, y_n),
            (x_e, y_c),
            (x_e, y_s),
            (x_c, y_s),
            (x_w, y_s),
            (x_w, y_c),
        ]
        .into_iter()
        .map(|(cx, cy)| {
            let l = (cx - half).max(0.0);
            let t = (cy - half).max(0.0);
            let r = (cx + half).min(mon_w);
            let b = (cy + half).min(mon_h);
            (
                (l * dpi).floor() as i32,
                (t * dpi).floor() as i32,
                (r * dpi).ceil() as i32,
                (b * dpi).ceil() as i32,
            )
        })
        .collect()
    } else {
        Vec::new()
    };

    RingGeometry {
        outer,
        inner,
        round_radius: if touch_any { 0 } else { (28. * dpi) as i32 },
        handles,
    }
}

#[derive(Clone, Copy)]
pub(crate) enum VideoOverlayInput {
    /// Pointer mode with 0 marks: border ring (+ screen-edge handle tabs) accepts resize drags,
    /// while the interior passes clicks through to recorded apps.
    Ring(Rect, (f64, f64)),
    /// Drawing tool active: solid region over the capture area receives drawing clicks; outside passes through.
    Solid(Rect),
    /// Pointer mode with drawn marks visible: remove `SetWindowRgn` FIRST so drawings are never clipped
    /// and `WS_EX_LAYERED` never clashes with a region, then enable full click-through.
    Passthrough,
}
/// Atomically updates click-through, focusability, and `SetWindowRgn` in strict main-thread
/// order so `WS_EX_LAYERED` (from `set_ignore_cursor_events(true)`) is NEVER combined with
/// a non-null `SetWindowRgn` (which turns transparent WebView2 surfaces white on Windows).
pub(crate) fn configure_video_overlay_input(
    window: &tauri::WebviewWindow,
    mode: VideoOverlayInput,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        let clone = window.clone();
        window
            .run_on_main_thread(move || {
                use windows::Win32::Graphics::Gdi::{
                    CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, SetWindowRgn,
                    RGN_DIFF, RGN_OR,
                };
                let Ok(raw) = clone.hwnd() else { return; };
                let hwnd = windows::Win32::Foundation::HWND(raw.0);
                let dpi = clone.scale_factor().unwrap_or(1.);
                match mode {
                    VideoOverlayInput::Passthrough => unsafe {
                        // Clear region FIRST so WS_EX_LAYERED never combines with SetWindowRgn.
                        SetWindowRgn(hwnd, None, false);
                        let _ = crate::floating_window::click_through(&clone, true);
                        let _ = clone.set_focusable(false);
                    },
                    VideoOverlayInput::Ring(rect, monitor_logical) => unsafe {
                        // Remove WS_EX_LAYERED FIRST before applying a ring region.
                        let _ = crate::floating_window::click_through(&clone, false);
                        let _ = clone.set_focusable(false);
                        let geom = ring_region_parts(rect, monitor_logical, dpi);
                        let outer = if geom.round_radius > 0 {
                            CreateRoundRectRgn(
                                geom.outer.0,
                                geom.outer.1,
                                geom.outer.2,
                                geom.outer.3,
                                geom.round_radius,
                                geom.round_radius,
                            )
                        } else {
                            CreateRectRgn(geom.outer.0, geom.outer.1, geom.outer.2, geom.outer.3)
                        };
                        if outer.0.is_null() {
                            return;
                        }
                        if let Some((il, it, ir, ib)) = geom.inner {
                            let inner = CreateRectRgn(il, it, ir, ib);
                            if inner.0.is_null() {
                                let _ = DeleteObject(outer.into());
                                return;
                            }
                            let _ = CombineRgn(Some(outer), Some(outer), Some(inner), RGN_DIFF);
                            let _ = DeleteObject(inner.into());
                        }
                        for (hl, ht, hr, hb) in geom.handles {
                            let part = CreateRectRgn(hl, ht, hr, hb);
                            if !part.0.is_null() {
                                let _ = CombineRgn(Some(outer), Some(outer), Some(part), RGN_OR);
                                let _ = DeleteObject(part.into());
                            }
                        }
                        if SetWindowRgn(hwnd, Some(outer), false) == 0 {
                            let _ = DeleteObject(outer.into());
                        }
                    },
                    VideoOverlayInput::Solid(rect) => unsafe {
                        // Remove WS_EX_LAYERED FIRST before applying the solid capture region.
                        let _ = crate::floating_window::click_through(&clone, false);
                        let pad = 4.0;
                        let solid = CreateRectRgn(
                            ((rect.x - pad) * dpi).floor() as i32,
                            ((rect.y - pad) * dpi).floor() as i32,
                            ((rect.x + rect.width + pad) * dpi).ceil() as i32,
                            ((rect.y + rect.height + pad) * dpi).ceil() as i32,
                        );
                        if !solid.0.is_null() && SetWindowRgn(hwnd, Some(solid), false) == 0 {
                            let _ = DeleteObject(solid.into());
                        }
                        let _ = clone.set_focusable(true);
                        let _ = clone.set_focus();
                    },
                }
            })
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        match mode {
            VideoOverlayInput::Passthrough => {
                crate::floating_window::click_through(&window, true).map_err(|e| e.to_string())?;
                window.set_focusable(false).map_err(|e| e.to_string())
            }
            VideoOverlayInput::Ring(rect, _) => {
                crate::floating_window::click_through(&window, false).map_err(|e| e.to_string())?;
                window.set_focusable(false).map_err(|e| e.to_string())?;
                set_frame_region(window, Some(rect))
            }
            VideoOverlayInput::Solid(_) => {
                set_frame_region(window, None)?;
                crate::floating_window::click_through(&window, false).map_err(|e| e.to_string())?;
                window.set_focusable(true).map_err(|e| e.to_string())?;
                window.set_focus().map_err(|e| e.to_string())
            }
        }
    }
}
#[cfg(not(windows))]
pub(crate) fn set_frame_region(window: &tauri::WebviewWindow, rect: Option<Rect>) -> Result<(), String> {
    crate::screen_capture::native::window_action(window, if rect.is_some() { 3 } else { 2 }, rect)
}
#[cfg(windows)]
pub(crate) fn set_frame_region(window: &tauri::WebviewWindow, rect: Option<Rect>) -> Result<(), String> {
    frame_region(window,rect,8.)
}
// A wider ring while dragging: fast moves outrun the region update, and an 8px
// ring would clip the edge being dragged until the pointer slows down.
#[cfg(not(windows))]
fn drag_frame_region(window: &tauri::WebviewWindow, rect: Option<Rect>) -> Result<(), String> {set_frame_region(window,rect)}
#[cfg(windows)]
fn drag_frame_region(window: &tauri::WebviewWindow, rect: Option<Rect>) -> Result<(), String> {frame_region(window,rect,96.)}
#[cfg(windows)]
fn frame_region(window: &tauri::WebviewWindow, rect: Option<Rect>, edge: f64) -> Result<(), String> {
    let clone=window.clone();
    window.run_on_main_thread(move || unsafe {
        use windows::Win32::Graphics::Gdi::{CreateRectRgn,CreateRoundRectRgn,CombineRgn,SetWindowRgn,DeleteObject,RGN_DIFF};
        let Ok(hwnd)=clone.hwnd() else {return;};
        let hwnd=windows::Win32::Foundation::HWND(hwnd.0);
        // DWM/WebView presents the transparent document itself. Forcing an
        // immediate background erase here flashes the monitor-sized surface.
        let Some(rect)=rect else {SetWindowRgn(hwnd,None,false);return;};
        let dpi=clone.scale_factor().unwrap_or(1.);
        let outer=CreateRoundRectRgn(((rect.x-edge)*dpi).floor() as i32,((rect.y-edge)*dpi).floor() as i32,
            ((rect.x+rect.width+edge)*dpi).ceil() as i32,((rect.y+rect.height+edge)*dpi).ceil() as i32,(28.*dpi) as i32,(28.*dpi) as i32);
        let inner=CreateRectRgn(((rect.x+edge)*dpi).ceil() as i32,((rect.y+edge)*dpi).ceil() as i32,
            ((rect.x+rect.width-edge)*dpi).floor() as i32,((rect.y+rect.height-edge)*dpi).floor() as i32);
        if outer.0.is_null()||inner.0.is_null() {
            if !outer.0.is_null(){let _=DeleteObject(outer.into());}
            if !inner.0.is_null(){let _=DeleteObject(inner.into());}return;
        }
        let _=CombineRgn(Some(outer),Some(outer),Some(inner),RGN_DIFF);
        let _=DeleteObject(inner.into());
        if SetWindowRgn(hwnd,Some(outer),false)==0 {let _=DeleteObject(outer.into());}
    }).map_err(|e|e.to_string())
}
#[tauri::command]
pub fn screen_frame_drag(app: tauri::AppHandle, window: tauri::WebviewWindow, active: bool) -> Result<(), String> {
    if !session::selector(window.label()) {return Err("Vista incorrecta".into());}
    let ctx=crate::screen_editor::context_for(&app,window.label()).ok_or("Captura no disponible")?;
    if ctx.source_label!=window.label(){return Err("Vista incorrecta".into());}
    crate::screen_editor::drag_controls(&app,&window,active)?;
    // Keep the window clipped to its ring while dragging: dropping the region
    // exposes the unpainted monitor-sized surface for a frame (a white flash at the
    // screen edges). Pointer capture still delivers moves outside the ring, and
    // screen_frame_preview moves the ring with the frame.
    if let Ok(mut last)=DRAG_RING.lock() {*last=None;}
    if !active {
        crate::screen_editor::sync_overlay_input(&app, &ctx)?;
        frozen_dim(&window,Some(ctx.rect),false);
        if let Some(committed) = crate::screen_editor::region_for(&app, window.label()) {
            update_native_backdrop(session::secondary(window.label()), committed);
        }
        ink_crop(&app,&window,&ctx,None);
    }
    crate::screen_editor::raise_controls(&app);
    Ok(())
}
/// The ring last applied during a drag. Rebuilding the window region forces DWM to
/// recompose the monitor-sized window, so it is only rebuilt once an edge nears the
/// rim of the wide drag ring.
static DRAG_RING: Mutex<Option<(String,Rect)>> = Mutex::new(None);
fn ring_still_covers(window:&str,rect:Rect)->bool {
    if !cfg!(windows) {return false;} // other platforms keep the thin ring
    let Ok(mut last)=DRAG_RING.lock() else {return false};
    let near=|a:f64,b:f64|(a-b).abs()<48.;
    if let Some((label,r))=last.as_ref() {
        if label==window&&near(r.x,rect.x)&&near(r.y,rect.y)&&near(r.x+r.width,rect.x+rect.width)&&near(r.y+r.height,rect.y+rect.height) {return true;}
    }
    *last=Some((window.to_string(),rect));
    false
}
#[tauri::command]
pub fn screen_frame_preview(app:tauri::AppHandle,window:tauri::WebviewWindow,id:String,rect:Rect)->Result<(),String> {
    let ctx=crate::screen_editor::context_for(&app,window.label()).ok_or("Captura no disponible")?;
    if ctx.id!=id||ctx.source_label!=window.label(){return Err("La captura ya termino".into());}
    let preview_region = region(rect,ctx.scale,window.inner_position().map_err(|e|e.to_string())?,window.inner_size().map_err(|e|e.to_string())?)?;
    if !ring_still_covers(window.label(),rect) {drag_frame_region(&window,Some(rect))?;}
    frozen_dim(&window,Some(rect),true);
    update_native_backdrop(session::secondary(window.label()), preview_region);
    ink_crop(&app,&window,&ctx,Some(rect));
    // The docks stay put while dragging and move on release (drag_controls):
    // moving a separate window every frame lags behind and covers the bottom edge.
    Ok(())
}
#[tauri::command]
pub async fn screen_resize_region(app: tauri::AppHandle, window: tauri::WebviewWindow, id:String, rect:Rect) -> Result<(),String> {
    tauri::async_runtime::spawn_blocking(move|| {
        let screen=session::screen(&app,window.label());let _gate=screen.gate.lock().map_err(|_|"Captura ocupada")?;
        let ctx=crate::screen_editor::context_for(&app,window.label()).ok_or("Captura no disponible")?;
        if ctx.id!=id||ctx.source_label!=window.label(){return Err("La captura ya termino".into());}
        let next=region(rect,ctx.scale,window.inner_position().map_err(|e|e.to_string())?,window.inner_size().map_err(|e|e.to_string())?)?;
        #[cfg(not(windows))]
        let next=crate::screen_capture::native::bind(&window,next)?;
        let phase=screen.state.lock().map_err(|_|"Estado ocupado")?.phase.clone();
        let bytes=if ctx.kind=="image" {
            if phase!="editing"{return Err("La captura ya termino".into());}
            Some(screen.snapshots.lock().map_err(|_|"Captura ocupada")?.get(window.label()).ok_or("Imagen no disponible")?.crop_png(next)?)
        }else{
            if !["recording","paused"].contains(&phase.as_str()){return Err("Espera a que termine el ajuste del video".into());}
            let active=screen.active.lock().map_err(|_|"Video ocupado")?;
            active.as_ref().ok_or("Video no disponible")?.stop.send(CaptureControl::Reframe(next)).map_err(|e|e.to_string())?;
            if phase=="recording"{screen.state.lock().map_err(|_|"Estado ocupado")?.phase="reframing".into();}
            None
        };
        crate::screen_editor::resize(&app,&window,&id,rect,next,bytes)
    }).await.map_err(|e|e.to_string())?
}
#[tauri::command]
pub async fn screen_select_image(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || select_image(&app))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
pub fn screen_selection_kind(app:tauri::AppHandle,window:tauri::WebviewWindow) -> String {
    let screen=session::screen(&app,window.label());
    let kind=screen
        .kind
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    kind
}
#[tauri::command]
// Async: the PNG encode runs on a worker thread, never on the main thread that drives the windows.
pub async fn screen_selection_image(app:tauri::AppHandle, window: tauri::WebviewWindow) -> Result<tauri::ipc::Response, String> {
    let label=window.label().to_owned();
    tauri::async_runtime::spawn_blocking(move || -> Result<tauri::ipc::Response, String> {
        let screen=session::screen(&app,&label);
        let source=session::frozen_source(&label).unwrap_or_else(||label.clone());
        let frame = screen.snapshots.lock().map_err(|_| "Captura ocupada")?.get(&source).cloned();
        selection_stage(&screen, "imagen pedida");
        let bytes = frame.map(|frame| frame.preview()).unwrap_or_default();
        selection_stage(&screen, "imagen enviada");
        Ok(tauri::ipc::Response::new(bytes))
    }).await.map_err(|e| e.to_string())?
}
/// Frame pacing of an area drag, measured in the selector: the drag runs in a transparent
/// full-monitor window, so its smoothness can only be observed on the real desktop.
#[tauri::command]
pub fn screen_selection_frames(app: tauri::AppHandle, frames: u32, p95: f64, max: f64) {
    let _ = app.state::<Store>().event(&format!("Seleccion de area: {frames} cuadros; p95 {p95:.0} ms; peor {max:.0} ms"));
}
#[tauri::command]
pub async fn screen_editor_background(app:tauri::AppHandle,id:String)->Result<tauri::ipc::Response,String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<tauri::ipc::Response, String> {
        let ctx=crate::screen_editor::context_for(&app,&id).filter(|c|c.id==id&&c.kind=="image").ok_or("Captura no disponible")?;
        let screen=session::screen(&app,&id);
        let frame=screen.snapshots.lock().map_err(|_|"Captura ocupada")?.get(&ctx.source_label).cloned().ok_or("Pantalla congelada no disponible")?;
        Ok(tauri::ipc::Response::new(frame.preview()))
    }).await.map_err(|e| e.to_string())?
}
fn frozen_generation(screen:&Screen)->Option<u64> {
    let kind=screen.kind.lock().ok()?.clone();
    let phase=screen.state.lock().ok()?.phase.clone();
    (kind=="image"&&["selecting","editing"].contains(&phase.as_str())).then(||screen.frozen_generation.load(Ordering::SeqCst))
}
#[tauri::command]
pub fn screen_frozen_state(app:tauri::AppHandle,window:tauri::WebviewWindow)->Option<u64> {
    session::frozen_source(window.label())?;
    frozen_generation(&session::screen(&app,window.label()))
}
#[tauri::command]
pub fn screen_frozen_ready(app:tauri::AppHandle,window:tauri::WebviewWindow,generation:u64)->Result<bool,String> {
    session::frozen_source(window.label()).ok_or("Vista incorrecta")?;
    let screen=session::screen(&app,window.label());
    let Ok(_gate) = screen.gate.try_lock() else { return Ok(false); };
    // A late response from a closed capture must never cover the live desktop.
    if frozen_generation(&screen)!=Some(generation){return Ok(true);}
    if !screen.selection_ready.load(Ordering::SeqCst){return Ok(false);}
    if screen.frozen_ready.lock().map_err(|_|"Captura ocupada")?.contains(window.label()){return Ok(true);}
    window.show().map_err(|e|e.to_string())?;
    #[cfg(windows)]
    crate::screen_editor::freeze_order(&window,true)?;
    screen.frozen_ready.lock().map_err(|_|"Captura ocupada")?.insert(window.label().into());
    selection_stage(&screen, "fondo listo");
    let frozen=window.clone();let app_copy=app.clone();
    app.run_on_main_thread(move||{
        if frozen_generation(&session::screen(&app_copy,frozen.label()))!=Some(generation){return;}
        let _=crate::screen_editor::raise_window(&frozen);
    }).map_err(|e|e.to_string())?;
    crate::screen_editor::raise_controls(&app);
    Ok(true)
}
#[tauri::command]
pub fn screen_overlay_ready(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<bool, String> {
    let screen=session::screen(&app,window.label());
    let Ok(_gate) = screen.gate.try_lock() else { return Ok(false); };
    if !screen.selection_ready.load(Ordering::SeqCst) {
        return Ok(false);
    }
    // The native selector owns this selection; a frame window prepared meanwhile
    // stays hidden until the chosen area is attached to it.
    if native_backdrop_active(screen.secondary) {
        return Ok(true);
    }
    if *screen.kind.lock().map_err(|_|"Captura ocupada")?=="image" &&
        screen.frozen_ready.lock().map_err(|_|"Captura ocupada")?.len()<screen.snapshots.lock().map_err(|_|"Captura ocupada")?.len() {
        return Ok(false);
    }
    if session::selector(window.label())
        && screen
            .state
            .lock()
            .map_err(|_| "Estado ocupado")?
            .phase
            == "selecting"
    {
        window.show().map_err(|e| e.to_string())?;
        // Reassert z-order after showing a reused selector, including over our own settings.
        crate::screen_editor::raise_window(&window)?;
        if window.label() == session::label(window.label(),"screen-select-0") {
            window.set_focus().map_err(|e| e.to_string())?;
            if let Some(started) = screen.selection_started.lock().map_err(|_| "Captura ocupada")?.take() {
                let stages = screen.selection_stages.lock().map(|mut s| std::mem::take(&mut *s).join(", ")).unwrap_or_default();
                let _ = app.state::<Store>().event(&format!("Selector web: mostrar solicitado a {} ms desde la solicitud ({stages})", started.elapsed().as_millis()));
                crate::screen_editor::warm(&app,window.label());
            }
        }
    }
    Ok(true)
}
#[tauri::command]
pub async fn screen_cancel_selection(app: tauri::AppHandle, window:tauri::WebviewWindow) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || cancel_selection_for(app,window.label()))
        .await
        .map_err(|e| e.to_string())?
}
pub fn cancel_selection_for(app: tauri::AppHandle, scope:&str) -> Result<(), String> {
    let screen = session::screen(&app,scope);
    let _gate = screen.gate.lock().map_err(|_| "Video ocupado")?;
    cancel_selection_locked(&app, &screen)
}
pub fn finish_image(app:tauri::AppHandle,id:&str)->Result<(),String> {
    let screen=session::screen(&app,id);
    let _gate=screen.gate.lock().map_err(|_|"Captura ocupada")?;
    // A cancelled export must not close a newer selection in the same window.
    if crate::screen_editor::context_for(&app,id).map(|ctx|ctx.id==id).unwrap_or(false) {
        cancel_selection_locked(&app,&screen)?;
    }
    Ok(())
}
fn cancel_selection_locked(app: &tauri::AppHandle, screen: &Screen) -> Result<(), String> {
    if ["selecting", "editing"].contains(
        &screen
            .state
            .lock()
            .map_err(|_| "Estado ocupado")?
            .phase
            .as_str(),
    ) {
        hide_selectors(app, &screen);
        screen.state.lock().map_err(|_| "Estado ocupado")?.phase = "idle".into();
    }
    Ok(())
}
#[tauri::command]
pub async fn screen_start(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    rect: Rect,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !session::selector(window.label()) {
            return Err("Seleccion no disponible".into());
        }
        let screen = session::screen(&app,window.label());
        let _gate = screen.gate.lock().map_err(|_| "Video ocupado")?;
        if screen.state.lock().map_err(|_| "Estado ocupado")?.phase != "selecting" {
            return Err("La seleccion ya termino".into());
        }
        let region = region(
            rect,
            window.scale_factor().map_err(|e| e.to_string())?,
            window.inner_position().map_err(|e| e.to_string())?,
            window.inner_size().map_err(|e| e.to_string())?,
        )?;
        #[cfg(not(windows))]
        let region = crate::screen_capture::native::bind(&window, region)?;
        let kind = screen.kind.lock().map_err(|_| "Estado ocupado")?.clone();
        let editor_started=Instant::now();
        for (label, other) in app.webview_windows() {
            if label.starts_with(if screen.secondary {"image-select-"} else {"screen-select-"}) && label != window.label() {
                let _ = crate::floating_window::click_through(&other, true);
                let _ = other.hide();
            }
        }
        show_indicator(&window, rect, &kind)?;
        if kind == "image" {
            let rgba = {
                let snapshots = screen.snapshots.lock().map_err(|_| "Captura ocupada")?;
                let frame = snapshots.get(window.label()).ok_or("La imagen de seleccion ya no esta disponible")?;
                // Keep every monitor frozen until this image editor is closed.
                frame.crop_rgba(region)?
            };
            let _=app.state::<Store>().event(&format!("Captura imagen: recorte preparado en {} ms",editor_started.elapsed().as_millis()));
            screen.state.lock().map_err(|_| "Estado ocupado")?.phase = "editing".into();
            let preferences: Preferences = app
                .state::<Store>()
                .get("screen_preferences")
                .unwrap_or_default();
            if preferences.image_auto_copy {
                match crate::screen_editor::copy_immediately_rgba(&app, &window, rect, region, rgba) {
                    Ok(true) => {
                        hide_selectors(&app, &screen);
                        *screen.state.lock().map_err(|_| "Estado ocupado")? = Status {
                            phase: "idle".into(),
                            copied: true,
                            ..Default::default()
                        };
                    }
                    Ok(false) => {} // Clipboard failure: keep the original image open for retry.
                    Err(error) => {
                        hide_selectors(&app, &screen);
                        screen.state.lock().map_err(|_| "Estado ocupado")?.phase = "error".into();
                        report_image_error(&app, error.clone());
                        return Err(error);
                    }
                }
                return Ok(());
            }
            if let Err(error) = crate::screen_editor::open_with_rgba(&app, &window, rect, region, rgba) {
                hide_selectors(&app, &screen);
                screen.state.lock().map_err(|_| "Estado ocupado")?.phase = "error".into();
                report_image_error(&app, error.clone());
                return Err(error);
            }
            return Ok(());
        }
        start_video_capture(&app, &screen, region, None, editor_started)?;
        // Configure tools while the encoder starts. The HUD stays in "starting"
        // until the worker verifies its first output; no recording is claimed early.
        if let Err(error) = crate::screen_editor::open(&app, &window, rect, region, "video") {
            abort_video_start(&app, &screen, error.clone());
            return Err(error);
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}
/// Undoes a video start whose capture windows could not be prepared.
fn abort_video_start(app: &tauri::AppHandle, screen: &Screen, error: String) {
    if let Some(active) = screen.active.lock().ok().and_then(|mut active| active.take()) {
        let _ = active.stop.send(CaptureControl::Cancel);
        let _ = active.thread.join();
    }
    hide_selectors(app, screen);
    report_error(app, error);
}
/// Starts the encoder worker for `region` (phase "starting"). With a gate it launches
/// at once and holds the recording until the countdown ends. Startup milestones
/// use the request to start the selected area as their common origin.
fn start_video_capture(
    app: &tauri::AppHandle,
    screen: &Screen,
    region: Region,
    gate: Option<StartGate>,
    requested: Instant,
) -> Result<(), String> {
    let prefs: Preferences = app
        .state::<Store>()
        .get("screen_preferences")
        .unwrap_or_default();
    let binary = ffmpeg(&app)?;
    // Each session has a private directory. Files remain available for pasting/recovery.
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("screen-recordings")
        .join(uuid::Uuid::new_v4().to_string());
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    if let Some(previous) = screen.active.lock().map_err(|_| "Video ocupado")?.take() {
        let _ = previous.stop.send(CaptureControl::Stop);
        let _ = previous.thread.join();
    }
    *screen.state.lock().map_err(|_| "Estado ocupado")? = Status {
        phase: "starting".into(),
        ..Default::default()
    };
    let (stop, stop_rx) = mpsc::channel();
    let (ready, ready_rx) = mpsc::channel();
    let state = screen.state.clone();
    let history_app = app.clone();
    let transcribe_microphone = crate::video_transcript::recording_enabled(&app.state::<Store>());
    let active_directory = dir.clone();
    let startup_generation = screen.frozen_generation.load(Ordering::SeqCst);
    let thread = std::thread::spawn(move || {
        let recovery_dir = dir.clone();
        let recovery_binary = binary.clone();
        capture(region, prefs, binary, dir, state.clone(), stop_rx, ready, transcribe_microphone, gate);
        let mut failed = state.lock().map(|s| s.phase == "error").unwrap_or(false);
        // The capture ended on its own: its frame, tools and Escape must go
        // away even when the recovery below leaves the session idle.
        let ended_with_error = failed;
        // A failed part usually still has its video and audio on disk: rebuild it
        // right away so the video and its transcript reach the library as usual.
        if failed && recovery_dir.join("recovery-error.txt").is_file() {
            match recover_session(&recovery_binary, &recovery_dir, transcribe_microphone) {
                Ok(output) => {
                    let copied = copy_file(&output);
                    if let Ok(mut status) = state.lock() {
                        let cause = std::mem::take(&mut status.error);
                        status.phase = "idle".into();
                        status.path = output.to_string_lossy().into();
                        status.copied = copied.is_ok();
                        status.notice = format!("La grabacion se recupero automaticamente ({cause}).");
                    }
                    let _ = history_app.state::<Store>().event("Grabacion recuperada automaticamente");
                    failed = false;
                }
                Err(_) => {
                    let _ = history_app.state::<Store>().event("No se pudo recuperar automaticamente el video");
                }
            }
        }
        if failed && transcribe_microphone && crate::capture_finalize::originals(&recovery_dir) > 0 {
            let engine = history_app.state::<crate::engine::Engine>();
            let recovery = crate::capture_finalize::preserve_microphone(&recovery_dir, &engine.recorder.root);
            let note = match recovery {
                Ok(Some(_)) => "Microfono conservado en Audios pendientes: podes transcribirlo sin esperar al video.".into(),
                Ok(None) => "No hay pista de microfono; se conservaron los originales del video.".into(),
                Err(error) => format!("Recuperacion automatica pendiente: {error}. Originales en {}", recovery_dir.display()),
            };
            let cause = state.lock().map(|s| s.error.clone()).unwrap_or_default();
            let _ = fs::write(recovery_dir.join("recovery-error.txt"), format!("{cause}\n{note}"));
            let _ = history_app.state::<Store>().event(&note);
            if let Ok(mut s) = state.lock() { s.error.push_str(&format!(" {note}")); }
        }
        let path = state
            .lock()
            .ok()
            .map(|s| s.path.clone())
            .unwrap_or_default();
        let processing_error = state.lock().map(|s| s.error.clone()).unwrap_or_default();
        if let Err(error) = crate::library::finish_processing_video(&history_app.state::<Store>(), &recovery_dir,
            if path.is_empty() { None } else { Some(Path::new(&path)) }, &processing_error) {
            let _ = history_app.state::<Store>().event(&format!("Estado del video en portapapeles: {error}"));
        }
        let _ = history_app.emit("library-changed", ());
        if !path.is_empty() {
            if transcribe_microphone {
                if let Err(error) = crate::video_transcript::enqueue(&history_app.state::<Store>(), Path::new(&path)) {
                    let _ = history_app.state::<Store>().event(&format!("Transcripcion de video: {error}"));
                }
            }
            if let Err(error) = crate::capture_history::remember(
                &history_app.state::<Store>(),
                "video",
                Path::new(&path),
            ) {
                let _ = history_app.state::<Store>().event(&error);
            }
        }
        if state.lock().is_ok_and(|status| status.phase == "error") {
            let _ = history_app.state::<Store>().event("No se pudo finalizar la captura de video");
        }
        if ended_with_error {
            let screen = history_app.state::<Screen>();
            if screen.frozen_generation.load(Ordering::SeqCst) == startup_generation { hide_selectors(&history_app, &screen); }
        }
    });
    let startup_directory = active_directory.clone();
    *screen.active.lock().map_err(|_| "Video ocupado")? = Some(Active { directory: active_directory, stop, thread });
    let startup_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        match ready_rx.recv() {
            Ok(Ok(timing)) => {
                let store = startup_app.state::<Store>();
                for (label, observed) in [
                    ("primeros bytes de cabecera MKV observados", timing.header),
                    ("primer cuadro enviado al encoder (observacion FFmpeg)", timing.frame),
                    ("primer paquete enviado al muxer (observacion FFmpeg)", timing.packet),
                ] {
                    if let Some(at) = observed {
                        let ms = at.saturating_duration_since(requested).as_millis();
                        let _ = store.event(&format!("Captura video: {label} a {ms} ms desde confirmar el area"));
                    }
                }
            },
            result => {
                let error = result.unwrap_or_else(|_| Err("El motor de video se cerro".into())).unwrap_err();
                let screen = startup_app.state::<Screen>();
                if let Ok(_gate) = screen.gate.lock() {
                    // Cancellation/new sessions must not be hidden by a late startup failure.
                    let active = screen.active.lock().ok().and_then(|mut a| {
                        if screen.frozen_generation.load(Ordering::SeqCst) == startup_generation && a.as_ref().is_some_and(|a| a.directory == startup_directory) { a.take() } else { None }
                    });
                    if let Some(active) = active {
                        let _ = active.thread.join();
                        hide_selectors(&startup_app, &screen);
                        report_error(&startup_app, error);
                    }
                };
            },
        }
    });
    Ok(())
}
pub fn stop(app: &tauri::AppHandle) -> Result<(), String> {
    let screen = app.state::<Screen>();
    let gate = screen.gate.lock().map_err(|_| "Video ocupado")?;
    stop_locked(app, &screen, gate)
}
fn stop_locked(app: &tauri::AppHandle, screen: &Screen, gate: MutexGuard<'_, ()>) -> Result<(), String> {
    let active = screen.active.lock().map_err(|_| "Video ocupado")?.take();
    if let Some(active) = active {
        let status = screen.state.lock().map(|s| s.clone()).unwrap_or_default();
        // The card must exist before the worker can finish, or it would stay "processing".
        if ["recording", "paused", "pausing", "resuming", "reframing"].contains(&status.phase.as_str()) {
            if let Ok(mut state) = screen.state.lock() {
                state.phase = "saving".into();
            }
            if let Err(error) = crate::library::processing_video(&app.state::<Store>(), &active.directory, status.seconds) {
                let _ = app.state::<Store>().event(&format!("No se pudo mostrar video pendiente: {error}"));
            }
        }
        let _ = app.emit("library-changed", ());
        let _ = active.stop.send(CaptureControl::Stop);
        // The worker finalizes the MP4 without keeping the capture UI visible.
        hide_selectors(app, screen);
        // Release the gate before joining so another shortcut press during "saving"
        // sees the saving phase and is ignored instead of opening a new selector.
        drop(gate);
        active
            .thread
            .join()
            .map_err(|_| "El motor de video se cerro inesperadamente")?;
        return Ok(());
    }
    hide_selectors(app, screen);
    drop(gate);
    Ok(())
}
#[tauri::command]
pub async fn screen_stop(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || stop(&app))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn screen_pause(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let screen = app.state::<Screen>();
        let _gate = screen.gate.lock().map_err(|_| "Video ocupado")?;
        let active = screen.active.lock().map_err(|_| "Video ocupado")?;
        let active = active.as_ref().ok_or("No hay una grabacion activa")?;
        let mut state = screen.state.lock().map_err(|_| "Estado ocupado")?;
        let (action, phase) = match state.phase.as_str() {
            "recording" => (CaptureControl::Pause, "pausing"),
            "paused" => (CaptureControl::Resume, "resuming"),
            _ => return Ok(()),
        };
        active
            .stop
            .send(action)
            .map_err(|_| "El motor de video se cerro")?;
        state.phase = phase.into();
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn screen_cancel(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let screen = app.state::<Screen>();
        let _gate = screen.gate.lock().map_err(|_| "Video ocupado")?;
        if let Some(active) = screen.active.lock().map_err(|_| "Video ocupado")?.take() {
            let _ = active.stop.send(CaptureControl::Cancel);
            active
                .thread
                .join()
                .map_err(|_| "El motor de video se cerro")?;
        }
        hide_selectors(&app, &screen);
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn screen_restart(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let screen = app.state::<Screen>();
        let _gate = screen.gate.lock().map_err(|_| "Video ocupado")?;
        if let Some(active) = screen.active.lock().map_err(|_| "Video ocupado")?.take() {
            let _ = active.stop.send(CaptureControl::Cancel);
            active
                .thread
                .join()
                .map_err(|_| "El motor de video se cerro")?;
        }
        hide_selectors(&app, &screen);
        select_locked(&app, &screen, "video", None)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[derive(Debug, PartialEq)]
enum ToggleAction {
    Select,
    Cancel,
    Stop,
    Wait,
}
fn gated_action(screen: &Screen) -> Result<(MutexGuard<'_, ()>, ToggleAction), String> {
    let gate = screen.gate.lock().map_err(|_| "Video ocupado")?;
    // Only configuration holds the gate; startup can be stopped while the
    // encoder is still preparing its first frame.
    let action = match screen
        .state
        .lock()
        .map_err(|_| "Estado ocupado")?
        .phase
        .as_str()
    {
        "recording" | "paused" | "pausing" | "resuming" | "reframing" => ToggleAction::Stop,
        "selecting" => ToggleAction::Cancel,
        "editing" => ToggleAction::Cancel,
        "starting" => ToggleAction::Stop,
        "saving" | "cancelling" => ToggleAction::Wait,
        _ => ToggleAction::Select,
    };
    Ok((gate, action))
}
pub fn toggle(app: &tauri::AppHandle) -> Result<(), String> {
    let screen = app.state::<Screen>();
    let (gate, action) = gated_action(&screen)?;
    match action {
        ToggleAction::Stop => stop_locked(app, &screen, gate),
        ToggleAction::Cancel => cancel_selection_locked(app, &screen),
        ToggleAction::Wait => Ok(()),
        ToggleAction::Select => select_locked(app, &screen, "video", None),
    }
}
pub(crate) fn copy_file(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err("El video temporal ya no existe".into());
    }
    #[cfg(windows)]
    let _clipboard = clipboard_win::Clipboard::new_attempts(20)
        .map_err(|e| format!("No se pudo abrir el portapapeles: {e}"))?;
    crate::video_transcript::write_open(&[path.to_string_lossy().into_owned()], "")
        .map_err(|e| format!("Video conservado, pero no se pudo copiar: {e}"))
}
#[tauri::command]
pub async fn screen_copy(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let screen = app.state::<Screen>();
        let path = screen.state.lock().map_err(|_| "Estado ocupado")?.path.clone();
        if path.is_empty() {
            return Err("Todavia no hay un video".into());
        }
        crate::video_transcript::copy_files(&app, &[PathBuf::from(&path)])?;
        if let Ok(mut state) = screen.state.lock() {
            if state.path == path {
                state.copied = true;
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
pub fn screen_reveal(screen: State<Screen>) -> Result<(), String> {
    let path = screen
        .state
        .lock()
        .map_err(|_| "Estado ocupado")?
        .path
        .clone();
    if path.is_empty() || !Path::new(&path).is_file() {
        return Err("El video temporal no esta disponible".into());
    }
    #[cfg(windows)]
    Command::new("explorer.exe")
        .arg(format!("/select,{path}"))
        .spawn()
        .map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    Command::new("/usr/bin/open").args(["-R", &path]).spawn().map_err(|e| e.to_string())?;
    #[cfg(target_os = "linux")]
    crate::platform::reveal_path(Path::new(&path))?;
    Ok(())
}

struct AudioTrack {
    #[cfg(windows)]
    _stream: cpal::Stream,
    #[cfg(not(windows))]
    _stream: Option<crate::screen_capture::native::AudioStream>,
    rx: mpsc::Receiver<(Instant, Vec<i16>)>,
    file: File,
    path: PathBuf,
    rate: u32,
    channels: u16,
    written: u64,
    fault: Arc<Mutex<String>>,
    dropped: Arc<AtomicU64>,
    scratch: Vec<u8>,
}
// About 20 s of 10 ms device buffers: a busy writer thread catches up instead of losing audio.
const AUDIO_QUEUE: usize = 2048;
fn samples<T: Copy>(
    data: &[T],
    convert: impl Fn(T) -> f32,
    time: Instant,
    tx: &mpsc::SyncSender<(Instant, Vec<i16>)>,
    dropped: &AtomicU64,
) {
    let values = data
        .iter()
        .map(|s| (convert(*s).clamp(-1., 1.) * 32767.).round() as i16)
        .collect();
    // A full queue drops this buffer only. Every buffer carries its capture time,
    // so the writer fills the gap with silence and the recording continues.
    if tx.try_send((time, values)).is_err() {
        dropped.fetch_add(1, Ordering::Relaxed);
    }
}
impl AudioTrack {
    #[cfg(windows)]
    fn new(system: bool, dir: &Path) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = if system {
            host.default_output_device()
        } else {
            host.default_input_device()
        }
        .ok_or(if system {
            "No hay salida de audio"
        } else {
            "No hay microfono"
        })?;
        let config = if system {
            device.default_output_config()
        } else {
            device.default_input_config()
        }
        .map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::sync_channel(AUDIO_QUEUE);
        let fault = Arc::new(Mutex::new(String::new()));
        let errors = fault.clone();
        let dropped = Arc::new(AtomicU64::new(0));
        let callback_dropped = dropped.clone();
        let on_error = move |e: cpal::StreamError| {
            if let Ok(mut err) = errors.lock() {
                *err = e.to_string();
            }
        };
        let cfg = crate::video_audio_clock::capture_config(&config);
        let mut clock = crate::video_audio_clock::CaptureClock::default();
        // CPAL's WASAPI backend enables loopback when an output device is opened as input.
        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => device.build_input_stream(
                &cfg,
                move |d: &[f32], info| samples(d, |v| v, clock.end(info,d.len(),cfg.sample_rate.0,cfg.channels), &tx, &callback_dropped),
                on_error,
                None,
            ),
            cpal::SampleFormat::I16 => device.build_input_stream(
                &cfg,
                move |d: &[i16], info| samples(d, |v| v as f32 / 32768., clock.end(info,d.len(),cfg.sample_rate.0,cfg.channels), &tx, &callback_dropped),
                on_error,
                None,
            ),
            cpal::SampleFormat::U16 => device.build_input_stream(
                &cfg,
                move |d: &[u16], info| {
                    samples(d, |v| (v as f32 - 32768.) / 32768., clock.end(info,d.len(),cfg.sample_rate.0,cfg.channels), &tx, &callback_dropped)
                },
                on_error,
                None,
            ),
            cpal::SampleFormat::I32 => device.build_input_stream(
                &cfg,
                move |d: &[i32], info| samples(d, |v| v as f32 / 2_147_483_648., clock.end(info,d.len(),cfg.sample_rate.0,cfg.channels), &tx, &callback_dropped),
                on_error,
                None,
            ),
            cpal::SampleFormat::F64 => device.build_input_stream(
                &cfg,
                move |d: &[f64], info| samples(d, |v| v as f32, clock.end(info,d.len(),cfg.sample_rate.0,cfg.channels), &tx, &callback_dropped),
                on_error,
                None,
            ),
            other => return Err(format!("Formato de audio no soportado: {other:?}")),
        }
        .map_err(|e| format!("No se pudo iniciar el audio: {e}"))?;
        let path = dir.join(if system {
            "system.pcm"
        } else {
            "microphone.pcm"
        });
        let file = File::create(&path).map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Self {
            _stream: stream,
            rx,
            file,
            path,
            rate: cfg.sample_rate.0,
            channels: cfg.channels,
            written: 0,
            fault,
            dropped,
            scratch: Vec::with_capacity(8192),
        })
    }
    #[cfg(not(windows))]
    fn new(system: bool, dir: &Path) -> Result<Self, String> {
        let (tx, rx) = mpsc::sync_channel(AUDIO_QUEUE);
        let fault = Arc::new(Mutex::new(String::new()));
        let dropped = Arc::new(AtomicU64::new(0));
        let callback_dropped = dropped.clone();
        let stream = crate::screen_capture::native::AudioStream::new(system, Box::new(move |time, values| {
            if tx.try_send((time, values)).is_err() { callback_dropped.fetch_add(1, Ordering::Relaxed); }
        }))?;
        let path = dir.join(if system { "system.pcm" } else { "microphone.pcm" });
        let file = File::create(&path).map_err(|e| e.to_string())?;
        Ok(Self { _stream: Some(stream), rx, file, path, rate: 48000, channels: 2, written: 0, fault, dropped, scratch: Vec::with_capacity(8192) })
    }
    fn silence(&mut self, samples: u64) -> Result<(), String> {
        let zeros = [0u8; 8192];
        let mut bytes = samples * 2;
        while bytes > 0 {
            let n = bytes.min(zeros.len() as u64) as usize;
            self.file
                .write_all(&zeros[..n])
                .map_err(|e| e.to_string())?;
            bytes -= n as u64;
        }
        self.written += samples;
        Ok(())
    }
    fn drain(&mut self, start: Instant) -> Result<(), String> {
        #[cfg(not(windows))]
        if let Some(stream) = &self._stream { stream.error()?; }
        let error = self.fault.lock().map_err(|_| "Audio ocupado")?.clone();
        if !error.is_empty() {
            return Err(error);
        }
        while let Ok((time, values)) = self.rx.try_recv() {
            if time <= start { continue; }
            let end_frame =
                (time.saturating_duration_since(start).as_secs_f64() * self.rate as f64).round() as u64;
            let (silence, skip) = crate::video_audio_clock::span(end_frame, values.len(), self.channels, self.written, self.rate);
            if silence > 0 { self.silence(silence)?; }
            let values = &values[skip..];
            pcm_bytes(values,&mut self.scratch);
            self.file.write_all(&self.scratch).map_err(|e| e.to_string())?;
            self.written += values.len() as u64;
        }
        Ok(())
    }
    fn finish(&mut self, start: Instant, seconds: f64) -> Result<(), String> {
        #[cfg(windows)]
        self._stream.pause().map_err(|e| e.to_string())?;
        #[cfg(not(windows))]
        { self._stream.take(); }
        self.drain(start)?;
        let lost = self.dropped.load(Ordering::Relaxed);
        if lost > 0 {
            let _ = fs::write(self.path.with_extension("gaps.txt"), format!("{lost} bloques de audio descartados y rellenados con silencio\n"));
        }
        let target = (seconds * self.rate as f64).round() as u64 * self.channels as u64;
        if target > self.written {
            self.silence(target - self.written)?;
        }
        self.file.set_len(target * 2).map_err(|e| e.to_string())?;
        self.file.sync_all().map_err(|e| e.to_string())
    }
}
// One capture part: copy the video stream and mix the raw PCM tracks into AAC.
fn mux_command(binary: &Path, video: &Path, tracks: &[(PathBuf, u32, u16)], output: &Path, log: &Path) -> Result<Command, String> {
    let mut mux = command(binary);
    mux.args(["-hide_banner", "-loglevel", "error", "-y", "-i"]).arg(video);
    for (path, rate, channels) in tracks {
        mux.args(["-f", "s16le", "-ar", &rate.to_string(), "-ac", &channels.to_string(), "-i"]).arg(path);
    }
    mux.args(["-map", "0:v:0", "-c:v", "copy"]);
    if tracks.len() == 2 {
        mux.args([
            "-filter_complex",
            "[1:a][2:a]amix=inputs=2:duration=longest:normalize=0,alimiter=limit=0.95[a]",
            "-map",
            "[a]",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
        ]);
    } else if tracks.len() == 1 {
        mux.args(["-map", "1:a:0", "-c:a", "aac", "-b:a", "192k"]);
    }
    // Resume can reopen a different Windows default device. Keep the encoded
    // audio format stable so all segments concatenate without resampling video.
    if !tracks.is_empty() {
        mux.args(["-ar", "48000", "-ac", "2"]);
    }
    mux.args(["-movflags", "+faststart"])
        .arg(output)
        .stdin(Stdio::null())
        .stderr(Stdio::from(File::create(log).map_err(|e| e.to_string())?));
    Ok(mux)
}
// Concatenate finished part MP4s without re-encoding.
fn join_segments(binary: &Path, dir: &Path, segments: &[PathBuf], output: &Path, seconds: f64) -> Result<(), String> {
    let manifest = segments
        .iter()
        .map(|path| {
            format!(
                "file '{}'\n",
                path.strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            )
        })
        .collect::<String>();
    let list = dir.join("segments.txt");
    fs::write(&list, manifest).map_err(|e| e.to_string())?;
    let mut join = command(binary);
    join.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "concat",
            "-safe",
            "1",
            "-i",
        ])
        .arg(&list)
        .args(["-c", "copy", "-movflags", "+faststart"])
        .arg(output)
        .stdin(Stdio::null())
        .stderr(Stdio::from(
            File::create(dir.join("join.log")).map_err(|e| e.to_string())?,
        ));
    let mut encoder = crate::encoder_job::Encoder::spawn(&mut join)?;
    wait_encoder(&mut encoder.child, seconds)?;
    if fs::metadata(output).map_err(|e| e.to_string())?.len() == 0 {
        return Err("El video quedo vacio".into());
    }
    Ok(())
}
fn finish_process(child: &mut Child) -> Result<(), String> {
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(b"q\n");
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return if status.success() {
                Ok(())
            } else {
                Err("El motor de video fallo; los archivos de recuperacion se conservaron".into())
            };
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(
                "El motor de video no respondio al detener; los originales se conservaron".into(),
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn pcm_bytes(values:&[i16],bytes:&mut Vec<u8>) {
    bytes.clear();
    for value in values {bytes.extend_from_slice(&value.to_le_bytes());}
}
fn cleanup_cancelled_session(dir:&Path,parts:&[PathBuf])->Result<(),String> {
    let uuid=dir.file_name().and_then(|v|v.to_str()).and_then(|v|uuid::Uuid::parse_str(v).ok()).ok_or("Directorio de captura invalido")?;
    if dir.parent().and_then(|v|v.file_name()).and_then(|v|v.to_str())!=Some("screen-recordings") {
        return Err("Directorio de captura invalido".into());
    }
    let resolved=dir.canonicalize().map_err(|e|e.to_string())?;
    if resolved.file_name().and_then(|v|v.to_str()).and_then(|v|uuid::Uuid::parse_str(v).ok())!=Some(uuid)
        || resolved.parent().and_then(|v|v.file_name()).and_then(|v|v.to_str())!=Some("screen-recordings") {
        return Err("Directorio de captura invalido".into());
    }
    // MSIX can redirect this UUID folder while the configured parent still resolves
    // to LocalAppData. Delete only part directories created by this worker, after
    // checking every resolved target remains directly inside the actual session.
    let targets:Result<Vec<_>,String>=parts.iter().enumerate().map(|(index,part)|{
        if part.parent()!=Some(dir)||part.file_name().and_then(|v|v.to_str())!=Some(format!("part-{index:04}").as_str()) {
            return Err("Parte de captura invalida".into());
        }
        let target=part.canonicalize().map_err(|e|e.to_string())?;
        if target.parent()!=Some(resolved.as_path())||target.file_name()!=part.file_name(){return Err("Parte de captura fuera de la sesion".into());}
        Ok(target)
    }).collect();
    for target in targets? {fs::remove_dir_all(target).map_err(|e|e.to_string())?;}
    // Never recursively delete the session root: unexpected files are preserved.
    fs::remove_dir(resolved).map_err(|e|e.to_string())
}
/// Caps Retina captures above 4096 px (VideoToolbox H.264 hardware limit) while
/// preserving aspect ratio and ensuring even dimensions for NV12 / H.264.
#[cfg(any(target_os = "macos", test))]
fn macos_video_size(width: u32, height: u32) -> (u32, u32) {
    let max_side = width.max(height);
    if max_side > 4096 {
        let scale = 4096.0 / max_side as f64;
        (
            ((width as f64 * scale).round() as u32 / 2 * 2).max(2),
            ((height as f64 * scale).round() as u32 / 2 * 2).max(2),
        )
    } else {
        (
            ((width + 1) / 2 * 2).min(4096).max(2),
            ((height + 1) / 2 * 2).min(4096).max(2),
        )
    }
}
/// Whether Windows `ddagrab` frames can go directly as D3D11 surfaces into NVENC
/// without downloading to CPU RAM (`hwdownload,format=bgra`) or forcing `-pix_fmt nv12`.
/// Limited to `h264_nvenc` when no pad/scale filter is needed; AMF/QSV/libx264 and
/// resized captures keep the CPU transfer path.
#[cfg(any(windows, test))]
fn windows_zero_copy_dda(
    region_size: (u32, u32),
    output_size: (u32, u32),
    dda: bool,
    encoder: Option<&str>,
) -> bool {
    dda && region_size == output_size && encoder == Some("h264_nvenc")
}
/// Builds the minimal Windows video filter graph, skipping no-op scale/pad passes
/// whenever captured dimensions already match the even output size and skipping
/// `hwdownload,format=bgra` on the zero-copy `ddagrab` -> `h264_nvenc` path.
#[cfg(any(windows, test))]
fn windows_video_filter(
    region_size: (u32, u32),
    output_size: (u32, u32),
    dda: bool,
    zero_copy: bool,
) -> Option<String> {
    let mut filters = Vec::new();
    let needs_resize = region_size != output_size;
    if dda && (!zero_copy || needs_resize) {
        filters.push("hwdownload,format=bgra".to_string());
    }
    if needs_resize {
        let padded = ((region_size.0 + 1) / 2 * 2, (region_size.1 + 1) / 2 * 2);
        if padded == output_size {
            filters.push("pad=ceil(iw/2)*2:ceil(ih/2)*2".to_string());
        } else {
            filters.push(format!(
                "pad=ceil(iw/2)*2:ceil(ih/2)*2,scale={}:{}:force_original_aspect_ratio=decrease:force_divisible_by=2,pad={}:{}:(ow-iw)/2:(oh-ih)/2,setsar=1",
                output_size.0, output_size.1, output_size.0, output_size.1
            ));
        }
    }
    if filters.is_empty() { None } else { Some(filters.join(",")) }
}
/// When the first part of a recording starts: the end of the on-screen countdown.
/// FFmpeg opens the source during the countdown. Only frames timestamped at or
/// after the cut enter the encoder.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct StartGate {
    pub at: Instant,
    /// The same moment in Unix microseconds, on the input demuxer's clock.
    wall_micros: u64,
}
#[cfg_attr(not(windows), allow(dead_code))]
impl StartGate {
    #[cfg(any(windows, test))]
    const WALL_ADVANCE_MARGIN_US: u64 = 5_000;

    pub(crate) fn after(delay: Duration) -> Self {
        let at = Instant::now() + delay;
        let wall_micros = (std::time::SystemTime::now() + delay)
            .duration_since(std::time::UNIX_EPOCH)
            .map(|time| time.as_nanos().div_ceil(1_000) as u64)
            .unwrap_or_default();
        Self { at, wall_micros }
    }

    #[cfg(windows)]
    fn clock_advanced(&self) -> bool {
        // Sampling wall time first makes any scheduling gap conservative.
        let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_micros() as u64);
        self.wall_ahead_at(Instant::now(), wall)
    }

    #[cfg(any(windows, test))]
    fn wall_ahead_at(&self, now: Instant, wall: u64) -> bool {
        let expected = self.wall_micros
            .saturating_add(now.saturating_duration_since(self.at).as_micros() as u64)
            .saturating_sub(self.at.saturating_duration_since(now).as_micros() as u64);
        wall > expected.saturating_add(Self::WALL_ADVANCE_MARGIN_US)
    }
}
/// Keep the demuxer's wall timestamps through the comparison. Compare in
/// microseconds before encoder time-base rounding, then rebase the kept frames.
#[cfg(any(windows, test))]
fn gate_filter(gate: StartGate) -> String {
    let cutoff = gate.wall_micros.saturating_add(StartGate::WALL_ADVANCE_MARGIN_US);
    format!("settb=AVTB,select='gte(pts,{cutoff})',setpts=PTS-STARTPTS")
}
#[derive(Clone, Copy, Debug, Default)]
struct VideoStartup {
    header: Option<Instant>,
    frame: Option<Instant>,
    packet: Option<Instant>,
}

fn capture_stats(child: &mut Child) -> Result<Arc<Mutex<VideoStartup>>, String> {
    let stdout = child.stdout.take().ok_or("No se pudo leer el progreso de la captura")?;
    let startup = Arc::new(Mutex::new(VideoStartup::default()));
    let worker = startup.clone();
    std::thread::Builder::new().name("whispera-capture-progress".into()).spawn(move || {
        let mut input = BufReader::new(stdout);
        let mut line = String::new();
        while input.read_line(&mut line).is_ok_and(|len| len > 0) {
            match line.trim() {
                "frame 0" => {
                    if let Ok(mut timing) = worker.lock() { timing.frame = Some(Instant::now()); }
                }
                "packet 0" => {
                    if let Ok(mut timing) = worker.lock() { timing.packet = Some(Instant::now()); }
                }
                _ => {}
            }
            line.clear();
        }
    }).map_err(|error| error.to_string())?;
    Ok(startup)
}

fn capture(
    mut region: Region,
    prefs: Preferences,
    binary: PathBuf,
    dir: PathBuf,
    state: Arc<Mutex<Status>>,
    stop: mpsc::Receiver<CaptureControl>,
    ready: mpsc::Sender<Result<VideoStartup, String>>,
    transcribe_microphone: bool,
    gate: Option<StartGate>,
) {
    let result = (|| -> Result<Option<(PathBuf, Vec<(PathBuf, u32, u16)>)>, String> {
        #[cfg(target_os = "macos")]
        let output_size = macos_video_size(region.width, region.height);
        #[cfg(not(target_os = "macos"))]
        let output_size = ((region.width + 1) / 2 * 2, (region.height + 1) / 2 * 2);
        let mut segments = Vec::new();
        let mut parts = Vec::new();
        let mut mics = Vec::new();
        let mut elapsed = 0.;
        let mut cancelled = false;
        // Only the first part waits for the countdown; a resumed or reframed part starts at once.
        let mut gate = gate;
        'capture: loop {
            let part = dir.join(format!("part-{:04}", parts.len()));
            fs::create_dir_all(&part).map_err(|e| e.to_string())?;
            parts.push(part.clone());
            let (path, mic, action, seconds) = record(
                region,
                output_size,
                prefs.clone(),
                binary.clone(),
                &part,
                &state,
                &stop,
                &ready,
                elapsed,
                transcribe_microphone,
                gate.take(),
            )?;
            elapsed += seconds;
            if let Some(path) = path {
                segments.push(path);
            }
            if let Some(mic) = mic {
                mics.push(mic);
            }
            match action {
                CaptureControl::Cancel => {
                    cancelled = true;
                    break;
                }
                CaptureControl::Pause => {
                    state.lock().map_err(|_| "Estado ocupado")?.phase = "paused".into();
                    loop {
                        match stop.recv().unwrap_or(CaptureControl::Stop) {
                            CaptureControl::Resume => break,
                            CaptureControl::Cancel => {
                                cancelled = true;
                                break 'capture;
                            }
                            CaptureControl::Stop => break 'capture,
                            CaptureControl::Pause => {}
                            CaptureControl::Reframe(next) => {region=next;}
                        }
                    }
                }
                CaptureControl::Reframe(next) => {region=next;}
                _ => break,
            }
        }
        if cancelled {
            // A transient file lock (e.g. antivirus) must not turn a cancellation into an error.
            let _ = cleanup_cancelled_session(&dir,&parts);
            return Ok(None);
        }
        state.lock().map_err(|_| "Estado ocupado")?.phase = "saving".into();
        let output = dir.join(format!(
            "Whispera-{}.mp4",
            chrono::Local::now().format("%Y-%m-%d_%H-%M-%S")
        ));
        if segments.len() == 1 {
            fs::rename(&segments[0], &output).map_err(|e| e.to_string())?;
        } else {
            join_segments(&binary, &dir, &segments, &output, elapsed)?;
            for path in segments {
                let _ = fs::remove_file(path);
            }
        }
        state.lock().map_err(|_| "Estado ocupado")?.seconds = elapsed;
        Ok(Some((output, mics)))
    })();
    match result {
        Ok(Some((path, mics))) => {
            // Put the MP4 in the clipboard before preparing microphone speech WAVs
            // so Ctrl+V works immediately instead of waiting on a third FFmpeg run.
            let copied = copy_file(&path);
            if let Ok(mut status) = state.lock() {
                status.phase = "idle".into();
                status.path = path.to_string_lossy().into();
                status.copied = copied.is_ok();
                status.error = copied.err().unwrap_or_default();
            }
            for (pcm, rate, channels) in mics {
                match crate::video_transcript::prepare(&binary, &pcm, rate, channels) {
                    Ok(()) => {
                        let _ = fs::remove_file(&pcm);
                    }
                    Err(error) => {
                        if let Some(parent) = pcm.parent() {
                            let _ = fs::write(parent.join("speech-error.txt"), error);
                        }
                    }
                }
            }
        }
        Ok(None) => {
            if let Ok(mut status) = state.lock() {
                *status = Status {
                    phase: "idle".into(),
                    ..Default::default()
                };
            }
        }
        Err(e) => {
            // A capture that never produced video or audio has nothing to recover.
            if crate::capture_finalize::originals(&dir) > 0 {
                let _ = fs::write(dir.join("recovery-error.txt"), &e);
            }
            let _ = ready.send(Err(e.clone()));
            if let Ok(mut status) = state.lock() {
                status.phase = "error".into();
                status.error = e;
            }
        }
    }
}

#[tauri::command]
pub async fn screen_pending(app: tauri::AppHandle) -> Result<Vec<crate::capture_finalize::PendingVideo>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::capture_finalize::pending(
            &app.path()
                .app_local_data_dir()
                .map_err(|e| e.to_string())?
                .join("screen-recordings"),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn screen_pending_reveal(app: tauri::AppHandle, id: String) -> Result<(), String> {
    uuid::Uuid::parse_str(&id).map_err(|_| "Identificador invalido")?;
    let root = app.path().app_local_data_dir().map_err(|e| e.to_string())?.join("screen-recordings");
    if !crate::capture_finalize::pending(&root)?.iter().any(|p| p.id == id) { return Err("Recuperacion no disponible".into()); }
    crate::platform::reveal_path(&root.join(id))
}

#[tauri::command]
pub async fn screen_pending_discard(app: tauri::AppHandle, id: String) -> Result<(), String> {
    let root = app.path().app_local_data_dir().map_err(|e| e.to_string())?.join("screen-recordings");
    let recording = app.state::<Screen>().active.lock().map_err(|_| "Video ocupado")?.as_ref()
        .is_some_and(|active| active.directory.ends_with(&id));
    if recording { return Err("Esa grabacion sigue en curso".into()); }
    tauri::async_runtime::spawn_blocking(move || crate::capture_finalize::discard(&root, &id))
        .await.map_err(|e| e.to_string())?
}

// Rebuilds a failed session from the originals it kept: finished part MP4s are
// reused, parts that stopped before muxing are muxed now. Originals are never deleted.
fn recover_session(binary: &Path, dir: &Path, transcribe: bool) -> Result<PathBuf, String> {
    let mut segments = Vec::new();
    for part in crate::capture_finalize::parts(dir)? {
        let finished = fs::read_dir(&part).map_err(|e| e.to_string())?.filter_map(Result::ok).map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "mp4")
                && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("Whispera-"))
                && fs::metadata(p).is_ok_and(|m| m.len() > 0));
        let segment = match finished {
            Some(path) => path,
            None => {
                let video = part.join("video.mkv");
                if !fs::metadata(&video).is_ok_and(|m| m.len() > 0) { continue; }
                let audio: Vec<_> = ["system", "microphone"].iter()
                    .map(|name| (*name, part.join(format!("{name}.pcm"))))
                    .filter(|(_, path)| fs::metadata(path).is_ok_and(|m| m.len() > 0))
                    .map(|(name, path)| { let (rate, channels) = crate::capture_finalize::track_format(&part, name); (path, rate, channels) })
                    .collect();
                let output = part.join("Whispera-recuperado.mp4");
                let mut mux = mux_command(binary, &video, &audio, &output, &part.join("recover.log"))?;
                let mut encoder = crate::encoder_job::Encoder::spawn(&mut mux)?;
                wait_encoder(&mut encoder.child, 0.)?;
                if !fs::metadata(&output).is_ok_and(|m| m.len() > 0) { return Err("El video recuperado quedo vacio".into()); }
                output
            }
        };
        if transcribe {
            crate::video_timing::record_part_duration(&segment, &part);
            let has_speech = fs::read_dir(&part).map_err(|e| e.to_string())?.filter_map(Result::ok)
                .any(|e| e.file_name().to_string_lossy().starts_with("speech-") && e.path().extension().is_some_and(|x| x == "wav"));
            let microphone = part.join("microphone.pcm");
            if !has_speech && fs::metadata(&microphone).is_ok_and(|m| m.len() > 0) {
                let (rate, channels) = crate::capture_finalize::track_format(&part, "microphone");
                if let Err(error) = crate::video_transcript::prepare(binary, &microphone, rate, channels) {
                    let _ = fs::write(part.join("speech-error.txt"), error);
                }
            }
        }
        segments.push(segment);
    }
    if segments.is_empty() { return Err("No quedo video para recuperar en los originales".into()); }
    let output = dir.join(format!("Whispera-{}.mp4", chrono::Local::now().format("%Y-%m-%d_%H-%M-%S")));
    let seconds = segments.iter().filter_map(|path| crate::video_timing::mp4_seconds(path)).sum();
    join_segments(binary, dir, &segments, &output, seconds)?;
    let _ = fs::remove_file(dir.join("recovery-error.txt"));
    Ok(output)
}

#[tauri::command]
pub async fn screen_pending_recover(app: tauri::AppHandle, id: String) -> Result<String, String> {
    uuid::Uuid::parse_str(&id).map_err(|_| "Identificador invalido")?;
    let root = app.path().app_local_data_dir().map_err(|e| e.to_string())?.join("screen-recordings");
    if !crate::capture_finalize::pending(&root)?.iter().any(|p| p.id == id) { return Err("Recuperacion no disponible".into()); }
    let dir = root.join(&id);
    let binary = ffmpeg(&app)?;
    let transcribe = crate::video_transcript::recording_enabled(&app.state::<Store>());
    let work_dir = dir.clone();
    let output = tauri::async_runtime::spawn_blocking(move || recover_session(&binary, &work_dir, transcribe))
        .await.map_err(|e| e.to_string())??;
    let store = app.state::<Store>();
    // The failed card becomes the finished video; without one, the video is added like a new capture.
    crate::library::finish_processing_video(&store, &dir, Some(&output), "")?;
    crate::library::remember_file(&store, &output)?;
    if transcribe {
        if let Err(error) = crate::video_transcript::enqueue(&store, &output) {
            let _ = store.event(&format!("Transcripcion de video: {error}"));
        }
    }
    if let Err(error) = crate::capture_history::remember(&store, "video", &output) { let _ = store.event(&error); }
    let _ = copy_file(&output);
    let _ = app.emit("library-changed", ());
    Ok(output.to_string_lossy().into_owned())
}

fn wait_encoder(child: &mut Child, seconds: f64) -> Result<(), String> {
    let deadline = Instant::now() + crate::capture_finalize::budget(seconds);
    loop {
        if let Some(exit) = child.try_wait().map_err(|e| e.to_string())? {
            return if exit.success() {
                Ok(())
            } else {
                Err("No se pudo preparar el MP4; los originales se conservaron".into())
            };
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("La preparacion del MP4 tardo demasiado; originales conservados".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn record(
    region: Region,
    output_size:(u32,u32),
    prefs: Preferences,
    binary: PathBuf,
    dir: &Path,
    state: &Arc<Mutex<Status>>,
    stop: &mpsc::Receiver<CaptureControl>,
    ready: &mpsc::Sender<Result<VideoStartup, String>>,
    elapsed: f64,
    transcribe_microphone: bool,
    gate: Option<StartGate>,
) -> Result<(Option<PathBuf>, Option<(PathBuf, u32, u16)>, CaptureControl, f64), String> {
    #[cfg(not(windows))]
    let _ = &gate;
    let video = dir.join("video.mkv");
    // Encode on the graphics card when one is available: libx264 at 30 fps took enough
    // CPU to make the whole desktop feel slow while recording. H.264 hardware encoders
    // stop at 4096 px and NVENC rejects frames under ~145 px (the probe uses 256), so
    // captures outside 256..=4096 keep the software encoder.
    #[cfg(windows)]
    let dda_key = |index| (index, region.width, region.height);
    #[cfg(windows)]
    let dda = crate::replay::dda_region_output(region.x, region.y, region.width, region.height)
        .filter(|(index, _, _)| !crate::replay::dda_recently_failed(dda_key(*index)));
    #[cfg(windows)]
    let hardware = {
        let fits=|side:u32|(256..=4096).contains(&side);
        if fits(output_size.0)&&fits(output_size.1) {crate::replay::hardware_encoder(&binary).ok()} else {None}
    };
    #[cfg(not(windows))]
    let hardware: Option<String> = None;
    #[cfg(target_os = "macos")]
    let capture_size = macos_video_size(region.width, region.height);
    let capture_command = |encoder: Option<&str>, use_dda: bool, allow_zero_copy: bool| -> Result<Command, String> {
    let log = File::create(dir.join("capture.log")).map_err(|e| e.to_string())?;
    let mut capture_command = command(&binary);
    #[cfg(windows)]
    {
        // Only boost priority when GPU-encoding; software libx264 on high-res captures
        // must not starve desktop input or audio threads.
        if encoder.is_some() {
            capture_command.creation_flags(0x08000000 | 0x00008000);
        }
        let active_dda = if use_dda { dda } else { None };
        let zero_copy = allow_zero_copy
            && windows_zero_copy_dda(
                (region.width, region.height),
                output_size,
                active_dda.is_some(),
                encoder,
            );
        capture_command.args(["-hide_banner", "-loglevel", "error", "-y"]);
        if gate.is_some() {
            capture_command.args(["-copyts", "-use_wallclock_as_timestamps", "1"]);
        }
        if let Some((idx, ox, oy)) = active_dda {
            capture_command.args([
                "-f",
                "lavfi",
                "-i",
                &format!(
                    "ddagrab=output_idx={idx}:framerate=30:draw_mouse=1:offset_x={ox}:offset_y={oy}:video_size={}x{}",
                    region.width, region.height
                ),
                "-an",
            ]);
        } else {
            capture_command.args([
                "-f",
                "gdigrab",
                "-framerate",
                "30",
                "-probesize",
                "32",
                "-analyzeduration",
                "0",
                "-draw_mouse",
                "1",
                "-offset_x",
                &region.x.to_string(),
                "-offset_y",
                &region.y.to_string(),
                "-video_size",
                &format!("{}x{}", region.width, region.height),
                "-i",
                "desktop",
                "-an",
            ]);
        }
        let filters: Vec<String> = gate.map(gate_filter).into_iter()
            .chain(windows_video_filter(
                (region.width, region.height),
                output_size,
                active_dda.is_some(),
                zero_copy,
            ))
            .collect();
        if !filters.is_empty() {
            capture_command.args(["-vf", &filters.join(",")]);
        }
        match encoder {
            Some(name) => {
                capture_command.args(crate::replay::encoder_args(name));
                if zero_copy {
                    capture_command.args(["-flush_packets", "1"]);
                } else {
                    capture_command.args(["-pix_fmt", "nv12", "-flush_packets", "1"]);
                }
            }
            None => {
                let preset = if (output_size.0 as u64 * output_size.1 as u64) > 2_000_000 {
                    "ultrafast"
                } else {
                    "veryfast"
                };
                capture_command.args([
                    "-c:v",
                    "libx264",
                    "-preset",
                    preset,
                    "-tune",
                    "zerolatency",
                    "-crf",
                    "18",
                    "-pix_fmt",
                    "yuv420p",
                    "-flush_packets",
                    "1",
                ]);
            }
        }
        // Keep the same frame ordering in every part, including after a pause.
        capture_command.args(["-bf", "0"]);
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (encoder, use_dda, allow_zero_copy);
        capture_command.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-use_wallclock_as_timestamps",
            "1",
            "-f",
            "rawvideo",
            "-pixel_format",
            "nv12",
            "-video_size",
            &format!("{}x{}", capture_size.0, capture_size.1),
            "-i",
            "pipe:0",
            "-an",
        ]);
        if capture_size != output_size {
            capture_command.args([
                "-vf",
                &format!(
                    "scale={}:{}:force_original_aspect_ratio=decrease:force_divisible_by=2,pad={}:{}:(ow-iw)/2:(oh-ih)/2,setsar=1",
                    output_size.0, output_size.1, output_size.0, output_size.1
                ),
            ]);
        }
        capture_command.args([
            "-c:v",
            "h264_videotoolbox",
            "-realtime",
            "1",
            "-allow_sw",
            "1",
            "-b:v",
            "12M",
            "-pix_fmt",
            "nv12",
            "-bf",
            "0",
            "-fps_mode",
            "cfr",
            "-r",
            "30",
            "-flush_packets",
            "1",
        ]);
    }
    #[cfg(target_os = "linux")]
    {
        let _ = (encoder, use_dda, allow_zero_copy);
        // Realtime preset: large screens must not starve the desktop being recorded.
        let preset = if output_size.0 as u64 * output_size.1 as u64 > 2_000_000 { "ultrafast" } else { "veryfast" };
        capture_command.args(["-hide_banner", "-loglevel", "error", "-y", "-use_wallclock_as_timestamps", "1"])
            .args(crate::screen_capture::native::x11grab_input(region.x, region.y, region.width, region.height)?)
            .args(["-an", "-vf", &format!("pad={}:{},setpts=PTS-STARTPTS", output_size.0, output_size.1),
                "-c:v", "libx264", "-preset", preset, "-tune", "zerolatency", "-crf", "18", "-pix_fmt", "yuv420p",
                "-bf", "0", "-fps_mode", "cfr", "-r", "30", "-flush_packets", "1"]);
    }
    capture_command.args([
        "-stats_enc_pre", "pipe:1", "-stats_enc_pre_fmt", "frame {n}",
        "-stats_mux_pre", "pipe:1", "-stats_mux_pre_fmt", "packet {n}",
    ]).arg(&video)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log));
    Ok(capture_command)
    };
    #[cfg(windows)]
    let initial_dda = dda.is_some();
    #[cfg(not(windows))]
    let initial_dda = false;
    #[cfg(windows)]
    let initial_zero_copy = windows_zero_copy_dda(
        (region.width, region.height),
        output_size,
        initial_dda,
        hardware.as_deref(),
    );
    #[cfg(not(windows))]
    let initial_zero_copy = false;
    // Launch the encoder first: it needs hundreds of milliseconds to load, open the
    // desktop duplication and the GPU encoder, and the audio devices open meanwhile.
    let mut encoder = crate::encoder_job::Encoder::spawn(&mut capture_command(
        hardware.as_deref(),
        initial_dda,
        initial_zero_copy,
    )?)?;
    let launched_at = Instant::now();
    let mut stats = capture_stats(&mut encoder.child)?;
    let mut header = None;
    // Open the audio only once the encoder is chosen: its first probe runs FFmpeg for
    // seconds on a cold start, and nothing drains the audio queue meanwhile. Buffers
    // older than the first frame are discarded by `drain`.
    let opened = (|| -> Result<Vec<AudioTrack>, String> {
        let mut tracks = Vec::new();
        if ["system", "both"].contains(&prefs.audio.as_str()) {
            tracks.push(AudioTrack::new(true, &dir)?);
        }
        if ["microphone", "both"].contains(&prefs.audio.as_str()) {
            tracks.push(AudioTrack::new(false, &dir)?);
        }
        for track in &tracks {
            let name = track.path.file_stem().and_then(|name| name.to_str()).unwrap_or("audio");
            crate::capture_finalize::remember_format(dir, name, track.rate, track.channels)?;
        }
        Ok(tracks)
    })();
    let mut tracks = match opened {
        Ok(tracks) => tracks,
        Err(error) => {
            // Same outcome as before the encoder ran first: no partial video is kept.
            drop(encoder);
            let _ = fs::remove_file(&video);
            return Err(error);
        }
    };
    #[cfg(target_os = "macos")]
    let mut native_video = crate::screen_capture::native::Video::start(region, capture_size,
        encoder.child.stdin.take().ok_or("No se pudo abrir el codificador")?)?;
    // On Windows try ddagrab + NVENC zero-copy first (when eligible), falling back
    // to ddagrab + hwdownload, then gdigrab + hardware, and finally gdigrab + libx264.
    let mut fallbacks: std::collections::VecDeque<(Option<String>, bool, bool)> = std::collections::VecDeque::new();
    #[cfg(windows)]
    {
        if dda.is_some() {
            if initial_zero_copy {
                if let Some(hw) = &hardware {
                    fallbacks.push_back((Some(hw.clone()), true, false));
                }
            }
            if let Some(hw) = &hardware {
                fallbacks.push_back((Some(hw.clone()), false, false));
            }
            fallbacks.push_back((None, false, false));
        } else if hardware.is_some() {
            fallbacks.push_back((None, false, false));
        }
    }
    let mut fallback_attempt = 0u32;
    #[cfg(windows)]
    let (mut using_dda, mut using_hardware, mut dda_fallback) = (initial_dda, hardware.is_some(), None);
    let mut launched = launched_at;
    // A gated start only produces its first frame at the gate: count from there.
    #[cfg(windows)]
    let since = |launched: Instant| gate.map_or(launched, |gate| gate.at.max(launched));
    #[cfg(not(windows))]
    let since = |launched: Instant| launched;
    // Wait for FFmpeg to actually create output, rather than reporting a successful spawn.
    let mut queued_control = None;
    #[cfg(windows)]
    let mut clock_advanced = false;
    let startup = (|| -> Result<bool, String> {
        loop {
            match stop.try_recv() {
                Ok(CaptureControl::Cancel | CaptureControl::Stop) => return Ok(true),
                Ok(action) => queued_control = Some(action),
                Err(_) => {},
            }
            #[cfg(target_os = "macos")]
            native_video.error()?;
            if header.is_none() && fs::metadata(&video).is_ok_and(|m| m.len() >= 4) {
                header = Some(Instant::now());
            }
            let timing = *stats.lock().map_err(|_| "Progreso de captura ocupado")?;
            #[cfg(windows)]
            if gate.is_some_and(|gate| gate.clock_advanced()) {
                // FFmpeg's frame timestamps use wall time. An observed forward step
                // outside the filter's margin invalidates this part regardless of pipe timing.
                clock_advanced = true;
                return Err("Cambio el reloj mientras se preparaba la captura".into());
            }
            if header.is_some() && timing.packet.is_some() {
                return Ok(false);
            }
            let exited = encoder.child.try_wait().map_err(|e| e.to_string())?.is_some();
            if !fallbacks.is_empty() && (exited || since(launched).elapsed() > Duration::from_secs(3)) {
                if let Some((next_encoder, next_dda, next_zero_copy)) = fallbacks.pop_front() {
                    #[cfg(windows)]
                    {
                        if using_dda && !next_dda && using_hardware == next_encoder.is_some() {
                            dda_fallback = dda.map(|(index, _, _)| dda_key(index));
                        } else {
                            dda_fallback = None;
                            if !using_dda && using_hardware {
                                // DDA failure alone says nothing about the encoder.
                                crate::replay::forget_hardware_encoder();
                            }
                        }
                        using_dda = next_dda;
                        using_hardware = next_encoder.is_some();
                    }
                    fallback_attempt += 1;
                    let _ = encoder.child.kill();
                    let _ = encoder.child.wait();
                    // The next encoder must report its own header, even if its
                    // predecessor left a header before failing to mux a packet.
                    if let Err(error) = fs::remove_file(&video) {
                        if error.kind() != std::io::ErrorKind::NotFound {
                            return Err(error.to_string());
                        }
                    }
                    let _ = fs::rename(
                        dir.join("capture.log"),
                        dir.join(format!("capture-fallback-{fallback_attempt}.log")),
                    );
                    encoder = crate::encoder_job::Encoder::spawn(&mut capture_command(
                        next_encoder.as_deref(),
                        next_dda,
                        next_zero_copy,
                    )?)?;
                    launched = Instant::now();
                    stats = capture_stats(&mut encoder.child)?;
                    header = None;
                    continue;
                }
            }
            if exited {
                return Err("No se pudo capturar la pantalla".into());
            }
            if since(launched).elapsed() > Duration::from_secs(10) {
                return Err("La captura de pantalla no inicio a tiempo".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    })();
    // Do not publish recording status until the scheduled gate has passed.
    #[cfg(windows)]
    let startup = startup.and_then(|cancelled| {
        let Some(gate) = gate.filter(|_| !cancelled) else { return Ok(cancelled) };
        while Instant::now() < gate.at {
            if gate.clock_advanced() {
                clock_advanced = true;
                return Err("Cambio el reloj mientras se preparaba la captura".into());
            }
            match stop.try_recv() {
                Ok(CaptureControl::Cancel | CaptureControl::Stop) => return Ok(true),
                Ok(action) => queued_control = Some(action),
                Err(_) => {}
            }
            if encoder.child.try_wait().map_err(|e| e.to_string())?.is_some() {
                return Err("No se pudo capturar la pantalla".into());
            }
            std::thread::sleep(gate.at.saturating_duration_since(Instant::now()).min(Duration::from_millis(5)));
        }
        Ok(false)
    });
    let child = &mut encoder.child;
    let cancelled = match startup {
        Ok(cancelled) => cancelled,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            #[cfg(windows)]
            if clock_advanced {
                fs::remove_file(&video).or_else(|error| {
                    if error.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(error) }
                }).map_err(|error| error.to_string())?;
            }
            return Err(e);
        }
    };
    if cancelled {
        let _ = child.kill(); let _ = child.wait();
        return Ok((None, None, CaptureControl::Cancel, 0.));
    }
    #[cfg(windows)]
    if let Some(key) = dda_fallback {
        crate::replay::remember_dda_failure(key);
    }
    let mut timing = *stats.lock().map_err(|_| "Progreso de captura ocupado")?;
    timing.header = header;
    #[cfg(windows)]
    let started = {
        let frame = timing.frame.or(timing.packet).unwrap_or(launched);
        gate.map_or(frame, |gate| frame.max(gate.at))
    };
    #[cfg(target_os = "macos")]
    let started = { let _ = launched; native_video.started };
    #[cfg(target_os = "linux")]
    let started = timing.frame.or(timing.packet).unwrap_or(launched);
    *state.lock().map_err(|_| "Estado ocupado")? = Status {
        phase: "recording".into(),
        seconds: elapsed,
        ..Default::default()
    };
    let _ = ready.send(Ok(timing));
    let mut error = None;
    let mut reason = CaptureControl::Stop;
    let mut last_status=Instant::now();
    loop {
        match queued_control.take().map(Ok).unwrap_or_else(||stop.recv_timeout(Duration::from_millis(25))) {
            Ok(CaptureControl::Resume) => continue,
            Ok(action) => {
                reason = action;
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            error = Some("La captura se interrumpio. Se conservaron los originales.".to_string());
            break;
        }
        #[cfg(target_os = "macos")]
        if let Err(e) = native_video.error() { error = Some(e); break; }
        for track in &mut tracks {
            if let Err(e) = track.drain(started) {
                error = Some(e);
                break;
            }
        }
        if error.is_some() {
            break;
        }
        if last_status.elapsed() >= Duration::from_millis(250) {
            state.lock().map_err(|_| "Estado ocupado")?.seconds = elapsed + started.elapsed().as_secs_f64();
            last_status=Instant::now();
        }
    }
    let seconds = started.elapsed().as_secs_f64();
    {
        let mut status = state.lock().map_err(|_| "Estado ocupado")?;
        status.seconds = elapsed + seconds;
        status.phase = if reason == CaptureControl::Pause {
            "pausing"
        } else if matches!(reason,CaptureControl::Reframe(_)) {
            "reframing"
        } else {
            "saving"
        }
        .into();
    }
    if reason == CaptureControl::Cancel {
        let _ = child.kill();
        let _ = child.wait();
        #[cfg(target_os = "macos")]
        { native_video.stop(); native_video.join(); }
        drop(tracks);
        return Ok((None, None, reason, seconds));
    }
    #[cfg(target_os = "macos")]
    native_video.stop();
    let finalized = finish_process(child);
    #[cfg(target_os = "macos")]
    native_video.join();
    for track in &mut tracks {
        track.finish(started, seconds)?;
    }
    finalized?;
    if let Some(e) = error {
        return Err(e);
    }
    let output = dir.join(format!(
        "Whispera-{}.mp4",
        chrono::Local::now().format("%Y-%m-%d_%H-%M-%S")
    ));
    let audio: Vec<_> = tracks.iter().map(|track| (track.path.clone(), track.rate, track.channels)).collect();
    let mut mux = mux_command(&binary, &video, &audio, &output, &dir.join("encode.log"))?;
    let mut mux_encoder = crate::encoder_job::Encoder::spawn(&mut mux)?;
    let mux_child = &mut mux_encoder.child;
    wait_encoder(mux_child, seconds)?;
    if transcribe_microphone { crate::video_timing::record_part_duration(&output, dir); }
    let mic = if transcribe_microphone {
        tracks
            .iter()
            .find(|track| track.path.file_name().is_some_and(|name| name == "microphone.pcm"))
            .map(|track| (track.path.clone(), track.rate, track.channels))
    } else {
        None
    };
    drop(tracks);
    // Only remove intermediate files after a complete, nonempty MP4 exists.
    if fs::metadata(&output).map_err(|e| e.to_string())?.len() == 0 {
        return Err("El video quedo vacio".into());
    }
    for file in ["video.mkv", "system.pcm", "microphone.pcm"] {
        if file == "microphone.pcm" && mic.is_some() { continue; }
        let _ = fs::remove_file(dir.join(file));
    }
    Ok((Some(output), mic, reason, seconds))
}

#[cfg(test)]
mod tests {
    #[test]
    fn frozen_desktop_only_lives_through_image_selection_and_editing() {
        let screen=super::Screen::new();
        screen.frozen_generation.store(7,super::Ordering::SeqCst);
        *screen.kind.lock().unwrap()="image".into();
        for phase in ["selecting","editing"] {
            screen.state.lock().unwrap().phase=phase.into();
            assert_eq!(super::frozen_generation(&screen),Some(7));
        }
        for phase in ["idle","saving","recording","paused"] {
            screen.state.lock().unwrap().phase=phase.into();
            assert_eq!(super::frozen_generation(&screen),None);
        }
        *screen.kind.lock().unwrap()="video".into();
        screen.state.lock().unwrap().phase="selecting".into();
        assert_eq!(super::frozen_generation(&screen),None);
    }
    #[test]
    fn cancelled_cleanup_preserves_unexpected_files_and_rejects_foreign_parts() {
        let root=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/cancel-check/screen-recordings");
        let dir=root.join(uuid::Uuid::new_v4().to_string());
        let part=dir.join("part-0000");fs::create_dir_all(&part).unwrap();
        fs::write(part.join("capture.log"),"test").unwrap();
        let outside=root.join(uuid::Uuid::new_v4().to_string());fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.txt"),"preserve").unwrap();
        assert!(cleanup_cancelled_session(&dir,&[part.clone(),outside.clone()]).is_err());
        assert!(part.join("capture.log").is_file());assert!(outside.join("keep.txt").is_file());
        fs::write(dir.join("keep.txt"),"unexpected").unwrap();
        assert!(cleanup_cancelled_session(&dir,&[part]).is_err());
        assert!(dir.join("keep.txt").is_file());assert!(outside.join("keep.txt").is_file());
        fs::remove_file(dir.join("keep.txt")).unwrap();fs::remove_dir(dir).unwrap();
        fs::remove_file(outside.join("keep.txt")).unwrap();fs::remove_dir(outside).unwrap();
    }
    #[test]
    #[cfg(windows)]
    fn cancelled_cleanup_handles_windows_virtualized_app_cache() {
        // Own fresh UUID only: never inspect or delete another user's recording.
        let root=PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("app.whispera.desktop.preview/screen-recordings");
        let dir=root.join(uuid::Uuid::new_v4().to_string());
        let part=dir.join("part-0000");fs::create_dir_all(&part).unwrap();
        fs::write(part.join("capture.log"),"isolated cleanup regression test").unwrap();
        cleanup_cancelled_session(&dir,&[part]).unwrap();
        assert!(!dir.exists());
    }
    #[test]
    fn video_remains_busy_until_finalization() {
        let screen = Screen::new();
        for phase in ["recording", "paused", "reframing", "saving"] {
            screen.state.lock().unwrap().phase = phase.into();
            assert!(screen.busy());
        }
        screen.state.lock().unwrap().phase = "idle".into();
        assert!(!screen.busy());
    }
    use super::*;
    #[test]
    fn repeated_image_key_keeps_an_open_or_chosen_selection() {
        // A selector on screen, or an area already chosen: the repeat does nothing.
        assert_eq!(image_press("selecting", "image", true, false), ImagePress::Ignore);
        assert_eq!(image_press("selecting", "image", false, true), ImagePress::Ignore);
        // Stale "selecting" without windows (Esc in flight, failed open) recovers.
        assert_eq!(image_press("selecting", "image", false, false), ImagePress::Restart);
        // A video area selection, an open editor or idle start a new image capture.
        assert_eq!(image_press("selecting", "video", true, false), ImagePress::Restart);
        assert_eq!(image_press("editing", "image", true, false), ImagePress::Restart);
        assert_eq!(image_press("idle", "image", false, false), ImagePress::Restart);
        assert_eq!(image_press("error", "image", false, false), ImagePress::Restart);
    }
    #[test]
    fn image_key_debounce_accepts_the_first_press_and_drops_fast_repeats() {
        let last = Mutex::new(None);
        let t0 = Instant::now();
        let window = Duration::from_millis(150);
        assert!(accept_press(&last, t0, window));
        assert!(!accept_press(&last, t0, window));
        assert!(!accept_press(&last, t0 + Duration::from_millis(80), window));
        assert!(!accept_press(&last, t0 + Duration::from_millis(149), window));
        assert!(accept_press(&last, t0 + Duration::from_millis(150), window));
        // The window restarts from the last accepted press, not the dropped ones.
        assert!(!accept_press(&last, t0 + Duration::from_millis(250), window));
        assert!(accept_press(&last, t0 + Duration::from_millis(400), window));
        // A clock that appears to go back never opens a second selection.
        assert!(!accept_press(&last, t0, window));
    }
    #[test]
    fn full_audio_queue_drops_one_buffer_without_failing_the_recording() {
        let (tx, rx) = mpsc::sync_channel(1);
        let dropped = AtomicU64::new(0);
        let now = Instant::now();
        samples(&[0.5f32, -0.5], |v| v, now, &tx, &dropped);
        samples(&[0.25f32, -0.25], |v| v, now + Duration::from_millis(10), &tx, &dropped);
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
        assert_eq!(rx.try_recv().unwrap().1, vec![16384, -16384]);
    }
    #[test]
    fn failed_session_is_rebuilt_with_audio_and_speech_from_its_originals() {
        let binary = test_ffmpeg();
        let session = std::env::temp_dir().join(format!("whispera-recover-{}", uuid::Uuid::new_v4()));
        let run = |args: &[&str], output: &Path| {
            assert!(command(&binary).args(["-hide_banner", "-loglevel", "error", "-y"]).args(args).arg(output).status().unwrap().success());
        };
        let tone: Vec<u8> = (0..48000 * 2).map(|i: i32| (((i / 2) as f64 * 440. * std::f64::consts::TAU / 48000.).sin() * 8000.) as i16).flat_map(i16::to_le_bytes).collect();
        let source = ["-f", "lavfi", "-i", "testsrc=size=64x48:rate=30:duration=1", "-c:v", "libx264", "-pix_fmt", "yuv420p"];
        // Part 0 finished normally; part 1 stopped before muxing (the failure being recovered).
        for index in 0..2 {
            let part = session.join(format!("part-{index:04}"));
            fs::create_dir_all(&part).unwrap();
            run(&source, &part.join("video.mkv"));
            fs::write(part.join("microphone.pcm"), &tone).unwrap();
            crate::capture_finalize::remember_microphone(&part, 48000, 2).unwrap();
        }
        let first = session.join("part-0000");
        fs::write(first.join("system.pcm"), &tone).unwrap();
        let audio = vec![(first.join("system.pcm"), 48000, 2), (first.join("microphone.pcm"), 48000, 2)];
        let mut mux = mux_command(&binary, &first.join("video.mkv"), &audio, &first.join("Whispera-1.mp4"), &first.join("encode.log")).unwrap();
        assert!(mux.status().unwrap().success());
        fs::remove_file(first.join("video.mkv")).unwrap();
        let second = session.join("part-0001");
        fs::write(second.join("system.pcm"), &tone).unwrap();
        fs::write(session.join("recovery-error.txt"), "El audio no pudo escribirse a tiempo").unwrap();

        let output = recover_session(&binary, &session, true).unwrap();
        let seconds = crate::video_timing::mp4_seconds(&output).unwrap();
        assert!((seconds - 2.).abs() < 0.2, "joined duration {seconds}");
        let probe = command(&binary).args(["-hide_banner", "-i"]).arg(&output).output().unwrap();
        assert!(String::from_utf8_lossy(&probe.stderr).contains("Audio: aac"), "recovered video keeps its sound");
        for part in [&first, &second] {
            assert!(part.join("speech-0000.wav").is_file(), "every part has microphone speech for the transcript");
            assert!(crate::video_timing::part_seconds(part).is_some());
        }
        assert!(second.join("video.mkv").is_file() && second.join("microphone.pcm").is_file(), "originals are kept");
        assert!(!session.join("recovery-error.txt").exists(), "the session leaves the pending list");
        fs::remove_dir_all(session).unwrap();
    }
    #[test]
    fn pcm_scratch_reuses_allocation_without_changing_samples() {
        let mut bytes=Vec::with_capacity(8192);
        let pointer=bytes.as_ptr();
        let values=[i16::MIN,-1,0,1,i16::MAX];
        pcm_bytes(&values,&mut bytes);
        assert_eq!(bytes,values.iter().flat_map(|value|value.to_le_bytes()).collect::<Vec<_>>());
        pcm_bytes(&[123,-456],&mut bytes);
        assert_eq!(bytes,[123i16,-456].iter().flat_map(|value|value.to_le_bytes()).collect::<Vec<_>>());
        assert_eq!(bytes.as_ptr(),pointer);
        pcm_bytes(&[],&mut bytes);assert!(bytes.is_empty());
    }
    #[test]
    fn existing_video_preferences_keep_their_shortcut() {
        let p: Preferences = serde_json::from_str(r#"{"audio":"none","hotkey":"alt+x"}"#).unwrap();
        assert_eq!(p.hotkey, "alt+x");
        assert_eq!(p.image_hotkey, "Control+Shift+F10");
        assert_eq!(p.frame_color, "#ffffff");
        assert!(!p.image_auto_copy);
    }
    #[test]
    fn border_color_is_validated() {
        assert!(valid_frame_color("#ffffff"));
        assert!(valid_frame_color("#12Ab34"));
        for invalid in ["white", "#fff", "#12345z", "#1234567", ""] {
            assert!(!valid_frame_color(invalid));
        }
    }
    #[test]
    #[cfg(windows)]
    #[ignore = "Plays a quiet synthetic tone and records only system loopback; run explicitly"]
    fn synthetic_system_audio_has_no_periodic_gaps_or_cuts() {
        let device=cpal::default_host().default_output_device().expect("No default output device");
        let config=device.default_output_config().unwrap();
        assert_eq!(config.sample_format(),cpal::SampleFormat::F32,"Synthetic output fixture requires Float32");
        let cfg:cpal::StreamConfig=config.into();let channels=cfg.channels as usize;let rate=cfg.sample_rate.0;
        let mut frame=0u64;
        let output=device.build_output_stream(&cfg,move |data:&mut [f32],_|{
            for values in data.chunks_exact_mut(channels){let value=(frame as f64*997.*std::f64::consts::TAU/rate as f64).sin() as f32*0.06;values.fill(value);frame+=1;}
        },|error|eprintln!("Synthetic output: {error}"),None).unwrap();
        let root=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/synthetic-video-audio").join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(&root).unwrap();
        let mut track=AudioTrack::new(true,&root).unwrap();output.play().unwrap();
        let start=Instant::now();
        while start.elapsed()<Duration::from_secs(3){std::thread::sleep(Duration::from_millis(25));track.drain(start).unwrap();}
        track.finish(start,start.elapsed().as_secs_f64()).unwrap();output.pause().unwrap();
        let bytes=fs::read(&track.path).unwrap();
        let values:Vec<f64>=bytes.chunks_exact(2).map(|v|i16::from_le_bytes([v[0],v[1]]) as f64/32768.).step_by(track.channels as usize).collect();
        let values=&values[track.rate as usize/2..track.rate as usize*5/2];
        let peak=values.iter().copied().map(f64::abs).fold(0.,f64::max);
        assert!(peak>0.0001,"No tone in loopback: output may be muted or routed elsewhere");
        let discontinuities=values.windows(2).filter(|pair|(pair[1]-pair[0]).abs()>peak*0.8).count();
        let silent_windows=values.chunks(track.rate as usize/100).filter(|chunk|chunk.iter().all(|s|s.abs()<peak*0.001)).count();
        eprintln!("Synthetic loopback: rate={} channels={} frames={} peak={peak:.6} discontinuities={discontinuities} silent_10ms_windows={silent_windows}; PCM={}",track.rate,track.channels,values.len(),track.path.display());
        assert_eq!(silent_windows,0,"Periodic silence damages video audio");
        assert!(discontinuities<5,"Periodic sample cuts damage video audio");
    }
    #[test]
    fn shortcut_queued_during_startup_stops_the_recording() {
        let screen = Arc::new(Screen::new());
        let gate = screen.gate.lock().unwrap();
        screen.state.lock().unwrap().phase = "selecting".into();
        let queued = screen.clone();
        let (entered_tx, entered_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            entered_tx.send(()).unwrap();
            let (_gate, action) = gated_action(&queued).unwrap();
            action
        });
        entered_rx.recv().unwrap();
        screen.state.lock().unwrap().phase = "recording".into();
        drop(gate);
        assert_eq!(worker.join().unwrap(), ToggleAction::Stop);
    }
    #[test]
    fn shortcut_finishes_paused_video_without_starting_another_selection() {
        let screen = Screen::new();
        for phase in ["starting", "paused", "pausing", "resuming", "reframing"] {
            screen.state.lock().unwrap().phase = phase.into();
            assert!(screen.busy());
            let (_guard, action) = gated_action(&screen).unwrap();
            assert_eq!(action, ToggleAction::Stop);
        }
    }
    #[test]
    #[cfg(windows)]
    #[ignore = "Records two tiny desktop regions without audio; run explicitly on Windows"]
    fn native_reframe_keeps_resolution_and_decodes_joined_video() {
        let binary=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../node_modules/ffmpeg-static/ffmpeg.exe");
        let root=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screen-smoke").join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(&root).unwrap();
        let regions=[Region{x:0,y:0,width:129,height:131,..Default::default() },Region{x:20,y:20,width:160,height:90,..Default::default() }];
        let mut elapsed=0.;
        for (index,area) in regions.into_iter().enumerate() {
            let dir=root.join(format!("part-{index:04}"));fs::create_dir_all(&dir).unwrap();
            let (tx,rx)=mpsc::channel();let (ready_tx,ready_rx)=mpsc::channel();
            let binary_clone=binary.clone();let dir_clone=dir.clone();let start=elapsed;
            let worker=std::thread::spawn(move||record(area,(130,132),Preferences{audio:"none".into(),..Default::default()},binary_clone,&dir_clone,&Arc::new(Mutex::new(Status::default())),&rx,&ready_tx,start,false,None));
            ready_rx.recv_timeout(Duration::from_secs(15)).unwrap().unwrap();
            std::thread::sleep(Duration::from_millis(400));
            let action=if index==0 {CaptureControl::Reframe(regions[1])}else{CaptureControl::Stop};
            tx.send(action).unwrap();
            let (path,_,reason,seconds)=worker.join().unwrap().unwrap();assert_eq!(reason,action);assert!(path.is_some());elapsed+=seconds;
        }
        // Use actual segment filenames; they are timestamped by the recorder.
        let mut list=String::new();
        for index in 0..2 {
            let path=fs::read_dir(root.join(format!("part-{index:04}"))).unwrap().filter_map(Result::ok).map(|e|e.path()).find(|p|p.extension().is_some_and(|e|e=="mp4")).unwrap();
            list.push_str(&format!("file '{}'\n",path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\',"/")));
        }
        fs::write(root.join("segments.txt"),list).unwrap();
        let joined=root.join("joined.mp4");
        let join=command(&binary).args(["-hide_banner","-loglevel","error","-y","-f","concat","-safe","1","-i"]).arg(root.join("segments.txt")).args(["-c","copy","-movflags","+faststart"]).arg(&joined).output().unwrap();
        assert!(join.status.success(),"{}",String::from_utf8_lossy(&join.stderr));
        let decode=command(&binary).args(["-hide_banner","-i"]).arg(&joined).args(["-f","null","-"]).output().unwrap();
        let info=String::from_utf8_lossy(&decode.stderr);
        assert!(decode.status.success()&&info.contains("130x132")&&info.contains("Video: h264"),"{info}");
        assert!(!info.contains("Audio:"));assert!(elapsed>0.);
        let resolved=root.canonicalize().unwrap();let allowed=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screen-smoke").canonicalize().unwrap();assert!(resolved.starts_with(allowed));fs::remove_dir_all(resolved).unwrap();
    }
    #[test]
    #[cfg(windows)]
    #[ignore = "Records a tiny desktop region and optional default audio devices; run explicitly on Windows"]
    fn native_capture_smoke_all_audio_modes() {
        let binary = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../node_modules/ffmpeg-static/ffmpeg.exe");
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/screen-smoke")
            .join(uuid::Uuid::new_v4().to_string());
        for audio in ["none", "system", "microphone", "both"] {
            let dir = root.join(audio);
            fs::create_dir_all(&dir).unwrap();
            let (stop_tx, stop_rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::channel();
            let state = Arc::new(Mutex::new(Status::default()));
            let binary_clone = binary.clone();
            let dir_clone = dir.clone();
            let prefs = Preferences {
                audio: audio.into(),
                ..Default::default()
            };
            let thread = std::thread::spawn(move || {
                let result = record(
                    Region {
                        x: 0,
                        y: 0,
                        width: 129,
                        height: 131,
                    ..Default::default() },
                    (130,132),
                    prefs,
                    binary_clone,
                    &dir_clone,
                    &state,
                    &stop_rx,
                    &ready_tx,
                    0.,
                    false,
                    None,
                );
                if let Err(error) = &result {
                    let _ = ready_tx.send(Err(error.clone()));
                }
                result
            });
            ready_rx
                .recv_timeout(Duration::from_secs(15))
                .expect("capture startup")
                .expect("capture ready");
            std::thread::sleep(Duration::from_millis(400));
            stop_tx.send(CaptureControl::Stop).unwrap();
            let (path, _, reason, _) = thread.join().unwrap().expect("MP4 finalization");
            assert_eq!(reason, CaptureControl::Stop);
            let path = path.expect("saved recording");
            assert!(fs::metadata(&path).unwrap().len() > 1000);
            let info = command(&binary)
                .args(["-hide_banner", "-i"])
                .arg(&path)
                .args(["-f", "null", "-"])
                .stderr(Stdio::piped())
                .output()
                .unwrap();
            assert!(
                info.status.success(),
                "{}",
                String::from_utf8_lossy(&info.stderr)
            );
            let metadata = String::from_utf8_lossy(&info.stderr);
            assert!(
                metadata.contains("Video: h264") && metadata.contains("130x132"),
                "{metadata}"
            );
            assert_eq!(
                metadata.contains("Audio: aac"),
                audio != "none",
                "{metadata}"
            );
        }
        // This smoke test never writes to the clipboard and removes its recordings.
        let resolved = root.canonicalize().unwrap();
        let allowed = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/screen-smoke")
            .canonicalize()
            .unwrap();
        assert!(resolved.starts_with(allowed));
        fs::remove_dir_all(resolved).unwrap();
    }
    #[test]
    fn countdown_filter_discards_red_frames_before_the_first_blue_frame() {
        let binary = test_ffmpeg();
        let epoch = 1_800_000_000_000_000u64;
        // The last red frame is at 466667 us, before the 475000 us cutoff,
        // even though it can round to the same encoder tick.
        let gate = StartGate { at: Instant::now(), wall_micros: epoch + 470_000 };
        assert!(!gate.wall_ahead_at(gate.at, epoch + 474_999));
        assert!(gate.wall_ahead_at(gate.at, epoch + 475_001));
        let filter = format!("settb=AVTB,setpts=PTS+{epoch},{}", gate_filter(gate));
        let source = "color=red:s=64x64:r=30:d=0.5[r];color=blue:s=64x64:r=30:d=0.5[b];[r][b]concat=n=2:v=1:a=0";
        let encoded = command(&binary).args([
            "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", source,
            "-vf", &filter, "-c:v", "libx264", "-tune", "zerolatency",
            "-f", "matroska", "pipe:1",
        ]).stdout(Stdio::piped()).output().unwrap();
        assert!(encoded.status.success(), "{}", String::from_utf8_lossy(&encoded.stderr));
        let mut decoder = command(&binary).args([
            "-hide_banner", "-loglevel", "error", "-i", "pipe:0", "-frames:v", "1",
            "-pix_fmt", "rgb24", "-f", "rawvideo", "pipe:1",
        ]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        decoder.stdin.take().unwrap().write_all(&encoded.stdout).unwrap();
        let frame = decoder.wait_with_output().unwrap();
        assert!(frame.status.success(), "{}", String::from_utf8_lossy(&frame.stderr));
        assert_eq!(frame.stdout.len(), 64 * 64 * 3);
        assert!(frame.stdout.chunks_exact(3).all(|rgb| rgb[0] < 20 && rgb[2] > 220));
    }
    #[test]
    #[cfg(windows)]
    #[ignore = "Records a tiny desktop region behind a countdown gate; run explicitly on Windows"]
    fn native_gated_start_waits_for_the_first_kept_frame() {
        let binary = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../node_modules/ffmpeg-static/ffmpeg.exe");
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screen-smoke").join(uuid::Uuid::new_v4().to_string());
        for encoder in ["hardware", "software"] {
            let dir = root.join(encoder);
            fs::create_dir_all(&dir).unwrap();
            let (stop_tx, stop_rx) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::channel();
            let state = Arc::new(Mutex::new(Status::default()));
            let gate = StartGate::after(Duration::from_millis(1500));
            let (binary_clone, dir_clone, state_clone) = (binary.clone(), dir.clone(), state.clone());
            // 129 px wide keeps the software encoder (hardware needs 256..=4096).
            let region = if encoder == "hardware" { Region { x: 0, y: 0, width: 320, height: 240, ..Default::default() } } else { Region { x: 0, y: 0, width: 129, height: 131, ..Default::default() } };
            let output_size = ((region.width + 1) / 2 * 2, (region.height + 1) / 2 * 2);
            let thread = std::thread::spawn(move || {
                let result = record(region, output_size, Preferences { audio: "none".into(), ..Default::default() }, binary_clone, &dir_clone, &state_clone, &stop_rx, &ready_tx, 0., false, Some(gate));
                if let Err(error) = &result { let _ = ready_tx.send(Err(error.clone())); }
                result
            });
            let timing = ready_rx.recv_timeout(Duration::from_secs(15)).expect("capture startup").expect("capture ready");
            // Recording is only claimed once the countdown is over.
            assert!(Instant::now() >= gate.at, "{encoder}: recording before the gate");
            assert_eq!(state.lock().unwrap().phase, "recording");
            assert!(timing.header.is_some() && timing.frame.is_some() && timing.packet.is_some());
            std::thread::sleep(Duration::from_millis(1000));
            stop_tx.send(CaptureControl::Stop).unwrap();
            let (path, _, reason, seconds) = thread.join().unwrap().expect("MP4 finalization");
            assert_eq!(reason, CaptureControl::Stop);
            let path = path.expect("saved recording");
            let info = command(&binary).args(["-hide_banner", "-i"]).arg(&path).args(["-vf", "showinfo", "-f", "null", "-"]).stderr(Stdio::piped()).output().unwrap();
            let text = String::from_utf8_lossy(&info.stderr);
            assert!(info.status.success(), "{text}");
            // The countdown frames are not in the file: it lasts about as long as the recording.
            let duration = text.split("Duration: ").nth(1).and_then(|rest| rest.split(',').next()).unwrap();
            let parts: Vec<f64> = duration.split(':').map(|v| v.parse().unwrap()).collect();
            let duration = parts[0] * 3600. + parts[1] * 60. + parts[2];
            assert!((duration - seconds).abs() < 0.35 && duration < 1.6, "{encoder}: {duration} s file for {seconds} s recorded
{text}");
            let first = text.lines().find(|line| line.contains("iskey:")).unwrap_or_default();
            assert!(first.contains("iskey:1"), "{encoder}: first frame is not a keyframe: {first}");
        }
        let resolved = root.canonicalize().unwrap();
        let allowed = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screen-smoke").canonicalize().unwrap();
        assert!(resolved.starts_with(allowed));
        fs::remove_dir_all(resolved).unwrap();
    }
    #[test]
    fn region_respects_dpi_and_negative_monitor_origin() {
        let r = region(
            Rect {
                x: 10.,
                y: 20.,
                width: 101.,
                height: 80.,
            },
            1.5,
            tauri::PhysicalPosition::new(-1920, 0),
            tauri::PhysicalSize::new(1920, 1080),
        )
        .unwrap();
        assert_eq!(
            r,
            Region {
                x: -1905,
                y: 30,
                width: 152,
                height: 120,
            ..Default::default() }
        );
    }
    #[test]
    fn macos_video_size_caps_retina_above_4096_and_enforces_even_dimensions() {
        assert_eq!(macos_video_size(5120, 2880), (4096, 2304));
        assert_eq!(macos_video_size(6016, 3384), (4096, 2304));
        assert_eq!(macos_video_size(3024, 1964), (3024, 1964));
        assert_eq!(macos_video_size(129, 131), (130, 132));
        assert_eq!(macos_video_size(4096, 2160), (4096, 2160));
    }
    #[test]
    fn windows_video_filter_skips_noop_scale_and_keeps_dda_hwdownload() {
        // Zero-copy eligibility: strictly ddagrab + h264_nvenc + matching dimensions.
        assert!(windows_zero_copy_dda((1920, 1080), (1920, 1080), true, Some("h264_nvenc")));
        assert!(!windows_zero_copy_dda((1920, 1080), (1920, 1080), false, Some("h264_nvenc")));
        assert!(!windows_zero_copy_dda((129, 131), (130, 132), true, Some("h264_nvenc")));
        assert!(!windows_zero_copy_dda((1920, 1080), (1920, 1080), true, Some("h264_amf")));
        assert!(!windows_zero_copy_dda((1920, 1080), (1920, 1080), true, Some("h264_qsv")));
        assert!(!windows_zero_copy_dda((1920, 1080), (1920, 1080), true, None));

        // Zero-copy ddagrab -> NVENC omits hwdownload,format=bgra completely.
        assert_eq!(windows_video_filter((1920, 1080), (1920, 1080), true, true), None);
        // Non-zero-copy ddagrab (AMF/QSV/libx264/fallback) keeps hwdownload,format=bgra.
        assert_eq!(windows_video_filter((1920, 1080), (1920, 1080), false, false), None);
        assert_eq!(
            windows_video_filter((1920, 1080), (1920, 1080), true, false).as_deref(),
            Some("hwdownload,format=bgra")
        );
        assert_eq!(
            windows_video_filter((129, 131), (130, 132), false, false).as_deref(),
            Some("pad=ceil(iw/2)*2:ceil(ih/2)*2")
        );
        // Resize/pad always forces hwdownload even if zero_copy was passed true.
        let reframed = windows_video_filter((160, 90), (130, 132), true, true).unwrap();
        assert!(reframed.starts_with("hwdownload,format=bgra,pad=") && reframed.contains("scale=130:132"));
    }
    #[test]
    fn rejects_invalid_or_out_of_bounds_selection() {
        for x in [f64::NAN, -1., 1900.] {
            assert!(region(
                Rect {
                    x,
                    y: 0.,
                    width: 100.,
                    height: 100.
                },
                1.,
                tauri::PhysicalPosition::new(0, 0),
                tauri::PhysicalSize::new(1920, 1080)
            )
            .is_err());
        }
    }
    #[test]
    fn ring_region_keeps_fullscreen_handles_visible_and_partial_area_ring_intact() {
        // Fullscreen 1366x768 at 1x DPI: thin 4px border + 8 explicit 18x18 handle regions.
        let full = ring_region_parts(
            Rect { x: 0., y: 0., width: 1366., height: 768. },
            (1366., 768.),
            1.0,
        );
        assert_eq!(full.outer, (0, 0, 1366, 768));
        assert_eq!(full.inner, Some((4, 4, 1362, 764)));
        assert_eq!(full.round_radius, 0);
        assert_eq!(full.handles.len(), 8);
        // Every handle square stays strictly inside the monitor and covers its center.
        for &(l, t, r, b) in &full.handles {
            assert!(l >= 0 && t >= 0 && r <= 1366 && b <= 768, "out of bounds: {:?}", (l, t, r, b));
            assert!(r - l >= 16 && b - t >= 16, "too small: {:?}", (l, t, r, b));
        }
        // Corner NW=(0,0,17,17), SE=(1349,751,1366,768), bottom-center S around x=683.
        assert_eq!(full.handles[0], (0, 0, 17, 17));
        assert_eq!(full.handles[4], (1349, 751, 1366, 768));
        assert!(full.handles[5].0 < 683 && full.handles[5].2 > 683 && full.handles[5].3 == 768);

        // Partial area away from monitor edges: classic 8px rounded ring, no extra tabs.
        let partial = ring_region_parts(
            Rect { x: 200., y: 150., width: 600., height: 400. },
            (1366., 768.),
            1.25,
        );
        assert_eq!(partial.outer, (240, 177, 1010, 698));
        assert_eq!(partial.inner, Some((260, 198, 990, 677)));
        assert_eq!(partial.round_radius, 35);
        assert!(partial.handles.is_empty());

        // Tiny 16x16 region does not invert inner cutout.
        let tiny = ring_region_parts(
            Rect { x: 100., y: 100., width: 16., height: 16. },
            (1366., 768.),
            1.0,
        );
        assert_eq!(tiny.inner, None);
    }
    #[test]
    #[cfg(windows)]
    fn capture_tool_exstyle_guard_strips_appwindow_and_preserves_input_flags() {
        use windows::{
            core::w,
            Win32::{
                Foundation::RECT,
                UI::WindowsAndMessaging::{
                    CreateWindowExW, DestroyWindow, GetClientRect, GetForegroundWindow,
                    GetWindowLongPtrW, IsWindowVisible, SetWindowLongPtrW, ShowWindow, GWL_EXSTYLE,
                    GWL_STYLE, SW_SHOW, WS_CAPTION, WS_CLIPSIBLINGS, WS_EX_APPWINDOW,
                    WS_EX_CLIENTEDGE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
                    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_EX_WINDOWEDGE, WS_MAXIMIZEBOX,
                    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_POPUP, WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
                },
            },
        };
        struct Owned(windows::Win32::Foundation::HWND);
        impl Drop for Owned {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
        unsafe {
            // Exact tao borderless window styles before our guard: WS_CAPTION | WS_SYSMENU | WS_EX_APPWINDOW.
            let tao_style = WS_OVERLAPPED | WS_CLIPSIBLINGS | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
            let tao_ex = WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
            let hwnd = Owned(
                CreateWindowExW(
                    tao_ex,
                    w!("STATIC"),
                    w!("Seleccionar area · Whispera"),
                    tao_style,
                    -32000,
                    -32000,
                    400,
                    300,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap(),
            );
            apply_capture_tool_styles(hwnd.0);
            let st = GetWindowLongPtrW(hwnd.0, GWL_STYLE) as u32;
            let ex = GetWindowLongPtrW(hwnd.0, GWL_EXSTYLE) as u32;
            assert_ne!(st & WS_POPUP.0, 0);
            assert_eq!(st & (WS_CAPTION.0 | WS_SYSMENU.0 | WS_THICKFRAME.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0), 0);
            assert_eq!(st & WS_VISIBLE.0, 0);
            assert_ne!(ex & WS_EX_TOOLWINDOW.0, 0);
            assert_eq!(ex & (WS_EX_APPWINDOW.0 | WS_EX_WINDOWEDGE.0 | WS_EX_CLIENTEDGE.0), 0);
            assert_ne!(ex & WS_EX_NOACTIVATE.0, 0);
            assert_ne!(ex & WS_EX_TOPMOST.0, 0);
            let mut client = RECT::default();
            GetClientRect(hwnd.0, &mut client).unwrap();
            assert_eq!((client.right - client.left, client.bottom - client.top), (400, 300), "zero non-client caption inset");

            // Simulate tao's apply_diff rewriting BOTH GWL_STYLE (restoring WS_CAPTION + WS_VISIBLE)
            // and GWL_EXSTYLE (restoring WS_EX_APPWINDOW + WS_EX_WINDOWEDGE + WS_EX_LAYERED|TRANSPARENT).
            let _ = SetWindowLongPtrW(hwnd.0, GWL_STYLE, (tao_style.0 | WS_VISIBLE.0) as isize);
            let _ = SetWindowLongPtrW(
                hwnd.0,
                GWL_EXSTYLE,
                (WS_EX_APPWINDOW.0 | WS_EX_WINDOWEDGE.0 | WS_EX_TOPMOST.0 | WS_EX_NOACTIVATE.0 | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as isize,
            );
            let st2 = GetWindowLongPtrW(hwnd.0, GWL_STYLE) as u32;
            let ex2 = GetWindowLongPtrW(hwnd.0, GWL_EXSTYLE) as u32;
            assert_ne!(st2 & WS_POPUP.0, 0);
            assert_ne!(st2 & WS_VISIBLE.0, 0, "WS_VISIBLE from tao show() is preserved");
            assert_eq!(st2 & (WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0), 0, "WS_CAPTION stays stripped");
            assert_ne!(ex2 & WS_EX_TOOLWINDOW.0, 0);
            assert_eq!(ex2 & (WS_EX_APPWINDOW.0 | WS_EX_WINDOWEDGE.0), 0);
            assert_ne!(ex2 & WS_EX_LAYERED.0, 0);
            assert_ne!(ex2 & WS_EX_TRANSPARENT.0, 0);
            assert_ne!(ex2 & WS_EX_NOACTIVATE.0, 0);

            // Clearing WS_VISIBLE from tao hide() is also preserved.
            let _ = SetWindowLongPtrW(hwnd.0, GWL_STYLE, tao_style.0 as isize);
            assert_eq!(GetWindowLongPtrW(hwnd.0, GWL_STYLE) as u32 & WS_VISIBLE.0, 0);

            // ShowWindow(SW_SHOW) while WS_EX_NOACTIVATE is set makes the window visible
            // without stealing foreground focus from the active app, with 0 non-client chrome.
            let fg_before = GetForegroundWindow();
            let _ = ShowWindow(hwnd.0, SW_SHOW);
            assert!(IsWindowVisible(hwnd.0).as_bool());
            assert_eq!(GetForegroundWindow(), fg_before);
            GetClientRect(hwnd.0, &mut client).unwrap();
            assert_eq!((client.right - client.left, client.bottom - client.top), (400, 300));
        }
    }
    #[test]
    fn find_in_path_resolves_custom_dirs_and_falls_back() {
        let root = std::env::temp_dir().join(format!("whispera-path-{}", uuid::Uuid::new_v4()));
        let missing = root.join("missing");
        let bin = root.join("sw/bin");
        fs::create_dir_all(&bin).unwrap();
        let fake = bin.join("ffmpeg");
        fs::write(&fake, b"").unwrap();
        let joined = std::env::join_paths([&missing, &bin]).unwrap();
        assert_eq!(find_in_path("ffmpeg", Some(joined), "/usr/bin/ffmpeg"), fake);
        assert_eq!(
            find_in_path("ffmpeg", Some(std::env::join_paths([&missing]).unwrap()), "/usr/bin/ffmpeg"),
            PathBuf::from("/usr/bin/ffmpeg")
        );
        assert_eq!(find_in_path("ffmpeg", None, "/usr/bin/ffmpeg"), PathBuf::from("/usr/bin/ffmpeg"));
        fs::remove_dir_all(&root).unwrap();
    }
}
