//! Tray menu drawn by Whispera itself. A native Win32 menu cannot be styled
//! (fixed bitmaps, misaligned accelerators), so a small window opens next to
//! the cursor once its page is ready, and closes when it loses focus.
use crate::storage::{Settings, Store};
use std::{sync::Mutex, time::Duration};
use tauri::{Emitter, Manager};

const LABEL: &str = "tray-menu";
const WIDTH: f64 = 312.;

#[derive(Default)]
pub struct TrayMenu {
    presentation: Mutex<Presentation>,
    height: Mutex<f64>,
}

#[derive(Default)]
struct Presentation {
    generation: u64,
    pending: Option<tauri::PhysicalPosition<f64>>,
    built: bool,
    ready: bool,
    shown: bool,
    focused: bool,
}

impl Presentation {
    fn request(&mut self, cursor: tauri::PhysicalPosition<f64>) {
        self.generation += 1;
        self.pending = Some(cursor);
    }

    fn take_ready_request(&mut self) -> Option<tauri::PhysicalPosition<f64>> {
        if self.built && self.ready { self.pending.take() } else { None }
    }

    fn may_close_on_blur(&self) -> bool {
        self.shown && self.focused && self.pending.is_none()
    }
}

/// "Control+Shift+Space" becomes the keycaps ["Ctrl", "Shift", "Espacio"].
pub fn shortcut_keys(value: &str) -> Vec<String> {
    if value.trim().is_empty() {
        return vec![];
    }
    if value.chars().count() == 1 {
        return vec![value.to_uppercase()];
    }
    value
        .split('+')
        .map(|part| match part {
            "Control" | "Ctrl" | "CommandOrControl" => "Ctrl".to_owned(),
            "Super" | "Meta" | "Cmd" | "Command" => if cfg!(target_os = "macos") { "Cmd" } else if cfg!(windows) { "Win" } else { "Super" }.to_owned(),
            "Alt" | "Option" => "Alt".to_owned(),
            "Space" => "Espacio".to_owned(),
            "Escape" => "Esc".to_owned(),
            "ArrowUp" => "↑".to_owned(),
            "ArrowDown" => "↓".to_owned(),
            "ArrowLeft" => "←".to_owned(),
            "ArrowRight" => "→".to_owned(),
            other => other
                .strip_prefix("Key")
                .or_else(|| other.strip_prefix("Digit"))
                .filter(|rest| rest.chars().count() == 1)
                .unwrap_or(other)
                .to_owned(),
        })
        .collect()
}

fn window(app: &tauri::AppHandle) -> Result<tauri::WebviewWindow, String> {
    static CONSTRUCTION: Mutex<()> = Mutex::new(());
    let _construction = CONSTRUCTION.lock().map_err(|_| "Menú ocupado")?;
    // A menu being destroyed for idleness is waited out and rebuilt, never reused.
    if let Some(window) = crate::lifecycle::usable(app, LABEL) {
        return Ok(window);
    }
    let window = tauri::WebviewWindowBuilder::new(app, LABEL, tauri::WebviewUrl::App("tray-menu.html".into()))
        .title("Whispera")
        .inner_size(WIDTH, 460.)
        .transparent(true)
        .decorations(false)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .visible(false)
        .build()
        .map_err(|e| e.to_string())?;
    crate::floating_window::apply(&window)?;
    crate::memory_guard::watch_renderer(&window);
    Ok(window)
}

/// Destroys the hidden menu now (memory pressure or a crashed renderer). The next click
/// rebuilds it. Returns whether it is going away.
pub fn release(app: &tauri::AppHandle) -> bool {
    let Some(window) = app.get_webview_window(LABEL) else { return false; };
    let state = app.state::<TrayMenu>();
    let Ok(mut presentation) = state.presentation.lock() else { return false; };
    if presentation.shown || presentation.pending.is_some() {
        return false;
    }
    // Also cancels the pending 30 s destroy scheduled by `hide`.
    presentation.generation += 1;
    if !crate::lifecycle::retire(&window) {
        return false;
    }
    presentation.built = false;
    presentation.ready = false;
    true
}

pub fn show(app: &tauri::AppHandle, cursor: tauri::PhysicalPosition<f64>) -> Result<(), String> {
    app.state::<TrayMenu>().presentation.lock().map_err(|_| "Menú ocupado")?.request(cursor);
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        // A cold WebView2 must be built from a worker. Building synchronously
        // inside the tray icon callback can block its owning message loop.
        let result = window(&app).and_then(|window| {
            let window_copy = window.clone();
            let app_copy = app.clone();
            window.run_on_main_thread(move || {
                let result = (|| {
                    app_copy.state::<TrayMenu>().presentation.lock().map_err(|_| "Menú ocupado")?.built = true;
                    present(&app_copy, &window_copy)
                })();
                if let Err(error) = result {
                    let _ = app_copy.state::<Store>().event(&format!("Menú de la bandeja: {error}"));
                }
            }).map_err(|error| error.to_string())
        });
        if let Err(error) = result {
            let _ = app.state::<Store>().event(&format!("Menú de la bandeja: {error}"));
        }
    });
    Ok(())
}

fn present(app: &tauri::AppHandle, window: &tauri::WebviewWindow) -> Result<(), String> {
    let state = app.state::<TrayMenu>();
    let Some(cursor) = state.presentation.lock().map_err(|_| "Menú ocupado")?.take_ready_request() else {
        return Ok(());
    };
    #[cfg(not(windows))]
    if window.is_visible().unwrap_or(false) {
        return hide(app);
    }
    let height = (*state.height.lock().map_err(|_| "Menú ocupado")?).max(200.);
    let monitor = app
        .monitor_from_point(cursor.x, cursor.y)
        .map_err(|e| e.to_string())?
        .or(app.primary_monitor().map_err(|e| e.to_string())?)
        .ok_or("No hay pantalla disponible")?;
    let scale = monitor.scale_factor();
    let work = monitor.work_area();
    let (w, h) = ((WIDTH * scale).round() as i32, (height * scale).round() as i32);
    let (left, top) = (work.position.x, work.position.y);
    let (right, bottom) = (left + work.size.width as i32, top + work.size.height as i32);
    let (cx, cy) = (cursor.x.round() as i32, cursor.y.round() as i32);
    // Open toward the screen's interior: above a bottom taskbar, left of a right one.
    let x = if cx + w <= right { cx } else { cx - w }.clamp(left, (right - w).max(left));
    let y = if cy - h >= top { cy - h } else { cy }.clamp(top, (bottom - h).max(top));
    window.set_size(tauri::PhysicalSize::new(w as u32, h as u32)).map_err(|e| e.to_string())?;
    window.set_position(tauri::PhysicalPosition::new(x, y)).map_err(|e| e.to_string())?;
    crate::set_webview_visible(window, true);
    {
        let mut presentation = state.presentation.lock().map_err(|_| "Menú ocupado")?;
        presentation.shown = true;
        presentation.focused = false;
    }
    window.show().map_err(|e| e.to_string())?;
    window.set_focus().map_err(|e| e.to_string())?;
    if window.is_focused().unwrap_or(false) {
        state.presentation.lock().map_err(|_| "Menú ocupado")?.focused = true;
    }
    let _ = window.emit_to(LABEL, "tray-menu-open", ());
    Ok(())
}

#[tauri::command]
pub fn tray_menu_ready(app: tauri::AppHandle, window: tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != LABEL {
        return Err("Ventana de menú no válida".into());
    }
    app.state::<TrayMenu>().presentation.lock().map_err(|_| "Menú ocupado")?.ready = true;
    present(&app, &window)
}

pub fn focus_changed(app: &tauri::AppHandle, focused: bool) {
    let Some(window) = app.get_webview_window(LABEL) else { return; };
    let actual = window.is_focused().unwrap_or(focused);
    let should_close = app.state::<TrayMenu>().presentation.lock().is_ok_and(|mut presentation| {
        if actual {
            presentation.focused = presentation.shown;
            false
        } else {
            presentation.may_close_on_blur()
        }
    });
    if should_close {
        let _ = hide(app);
    }
}

fn hide(app: &tauri::AppHandle) -> Result<(), String> {
    let generation = {
        let state = app.state::<TrayMenu>();
        let mut presentation = state.presentation.lock().map_err(|_| "Menú ocupado")?;
        if !presentation.shown && presentation.pending.is_none() { return Ok(()); }
        presentation.pending = None;
        presentation.shown = false;
        presentation.focused = false;
        presentation.generation += 1;
        presentation.generation
    };
    if let Some(window) = app.get_webview_window(LABEL) {
        window.hide().map_err(|e| e.to_string())?;
        crate::set_webview_visible(&window, false);
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let Some(window) = app.get_webview_window(LABEL) else { return; };
            let window_copy = window.clone();
            let _ = window.run_on_main_thread(move || {
                let state = app.state::<TrayMenu>();
                let should_drop = state.presentation.lock().is_ok_and(|presentation| {
                    presentation.generation == generation && !presentation.shown
                });
                if should_drop && !window_copy.is_visible().unwrap_or(true) && crate::lifecycle::retire(&window_copy) {
                    if let Ok(mut presentation) = state.presentation.lock() {
                        presentation.built = false;
                        presentation.ready = false;
                    }
                }
            });
        });
    }
    Ok(())
}

#[tauri::command]
pub fn tray_menu_state(app: tauri::AppHandle) -> serde_json::Value {
    let store = app.state::<Store>();
    let settings: Settings = store.get("settings").unwrap_or_default();
    let screen: crate::screen::Preferences = store.get("screen_preferences").unwrap_or_default();
    let phase = app.state::<crate::engine::Engine>().recorder.snapshot().phase;
    serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "phase": phase,
        "videoBusy": crate::screen::busy(&app),
        "update": crate::updates::available_version(&app),
        "theme": settings.app_theme,
        "background": settings.app_background,
        "shortcuts": {
            "recorder": shortcut_keys(&settings.hotkey),
            "video": shortcut_keys(&screen.hotkey),
            "capture": shortcut_keys(&screen.image_hotkey),
            "library": shortcut_keys(&crate::library::hotkey(&app)),
        },
    })
}

/// The page reports its natural height so the window hugs the card.
#[tauri::command]
pub fn tray_menu_fit(app: tauri::AppHandle, window: tauri::WebviewWindow, height: f64) -> Result<(), String> {
    if window.label() != LABEL || !height.is_finite() || !(120. ..=900.).contains(&height) {
        return Err("Tamaño de menú no válido".into());
    }
    *app.state::<TrayMenu>().height.lock().map_err(|_| "Menú ocupado")? = height;
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let size = window.inner_size().map_err(|e| e.to_string())?;
    let target = (height * scale).round() as u32;
    if size.height != target && window.is_visible().unwrap_or(false) {
        // Keep the edge nearest the cursor fixed (the bottom when opened upward).
        let position = window.outer_position().map_err(|e| e.to_string())?;
        window.set_size(tauri::PhysicalSize::new(size.width, target)).map_err(|e| e.to_string())?;
        window
            .set_position(tauri::PhysicalPosition::new(position.x, position.y + size.height as i32 - target as i32))
            .map_err(|e| e.to_string())?;
    } else if size.height != target {
        window.set_size(tauri::PhysicalSize::new(size.width, target)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn tray_menu_action(app: tauri::AppHandle, window: tauri::WebviewWindow, action: String) -> Result<(), String> {
    if window.label() != LABEL {
        return Err("Acción no válida".into());
    }
    hide(&app)?;
    run(&app, &action);
    Ok(())
}

/// Linux trays only show native menus and never report clicks on the icon.
#[cfg(target_os = "linux")]
pub fn native_menu(app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    tauri::menu::MenuBuilder::new(app)
        .text("recorder", "Dictado").text("import", "Transcribir archivo…").separator()
        .text("screenshot", "Capturar pantalla").text("screen", "Grabar pantalla").text("library", "Portapapeles").separator()
        .text("settings", "Configuración").text("updates", "Buscar actualizaciones").separator()
        .text("quit", "Salir de Whispera").build()
}

pub fn run(app: &tauri::AppHandle, action: &str) {
    use crate::{engine, library, lifecycle, replay, screen};
    let app = app.clone();
    match action {
        "library" => { tauri::async_runtime::spawn(async move { let _ = library::library_toggle(app).await; }); }
        "settings" => { if let Err(error) = crate::open_settings(app.clone()) { let _ = app.state::<Store>().event(&error); } }
        "updates" => { let _ = crate::open_updates(app); }
        "recorder" => { tauri::async_runtime::spawn_blocking(move || { let _ = crate::show_recorder(app); }); }
        "import" => {
            tauri::async_runtime::spawn(async move {
                if let Err(error) = crate::open_import(app.clone()).await { let _ = app.state::<Store>().event(&error); }
            });
        }
        "screen" => {
            tauri::async_runtime::spawn_blocking(move || { if let Err(error) = screen::select(&app) { screen::report_error(&app, error); } });
        }
        "screenshot" => {
            tauri::async_runtime::spawn_blocking(move || { if let Err(error) = screen::select_image(&app) { screen::report_image_error(&app, error); } });
        }
        "quit" => {
            lifecycle::record("Quit requested from tray");
            tauri::async_runtime::spawn_blocking(move || {
                let _ = screen::stop(&app);
                engine::shutdown(&app);
                replay::stop(&app);
                app.exit(0);
            });
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_new_click_survives_an_old_blur_and_waits_for_a_ready_window() {
        let mut state = Presentation { shown: true, focused: true, ..Default::default() };
        assert!(state.may_close_on_blur());
        let cursor = tauri::PhysicalPosition::new(123., 456.);
        state.request(cursor);
        assert!(!state.may_close_on_blur());
        assert_eq!(state.take_ready_request(), None);
        state.built = true;
        assert_eq!(state.take_ready_request(), None);
        state.ready = true;
        assert_eq!(state.take_ready_request(), Some(cursor));
        assert_eq!(state.take_ready_request(), None);
    }

    #[test]
    fn shortcuts_become_keycaps() {
        assert_eq!(shortcut_keys("Control+Shift+Space"), ["Ctrl", "Shift", "Espacio"]);
        assert_eq!(shortcut_keys("Alt+KeyZ"), ["Alt", "Z"]);
        assert_eq!(shortcut_keys("Super+Digit4"), [if cfg!(target_os = "macos") { "Cmd" } else if cfg!(windows) { "Win" } else { "Super" }, "4"]);
        assert_eq!(shortcut_keys("|"), ["|"]);
        assert!(shortcut_keys("").is_empty());
    }
}
