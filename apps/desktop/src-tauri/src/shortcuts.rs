use std::str::FromStr;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use tauri::Manager;
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut};

#[cfg(any(not(windows), test))]
#[path = "macos/shortcuts.rs"]
mod macos;

/// Event emitted to the Settings (`main`) window while `shortcut_capture(true)` is active
/// when the low-level Windows keyboard hook captures a key or combination (including keys
/// intercepted by Windows before WebView2 sees them, such as `PrintScreen` and Copilot
/// `Shift+Super+F23`). Payload is a string in the same format as `eventHotkey` (e.g.
/// `"PrintScreen"`, `"Shift+Super+F23"`, `"Control+Alt+KeyA"`, `"|"`, `"<"`).
pub const CAPTURED_EVENT: &str = "shortcut-captured";

#[derive(Default)]
pub struct Capture {
    pub active: AtomicBool,
    gate: Mutex<()>,
    #[cfg(target_os = "windows")]
    hook: Mutex<Option<capture_hook::Handle>>,
}

/// Mirror of `Capture::active` for keyboard hooks, which must not lock app state.
pub static CHOOSING: AtomicBool = AtomicBool::new(false);

/// Shortcuts routed through `windows_capture_keys`'s `WH_KEYBOARD_LL` hook on Windows
/// instead of `RegisterHotKey`, because Windows Shell owns them (bare `PrintScreen` for
/// Snipping Tool, `Shift+Super+F23` for Copilot) or `global-hotkey` omits their VK
/// (`Code::IntlBackslash` / `VK_OEM_102`).
pub fn is_hook_managed(key: Shortcut) -> bool {
    #[cfg(target_os = "windows")]
    {
        (key.mods.is_empty() && key.key == Code::PrintScreen)
            || (key.mods == (Modifiers::SHIFT | Modifiers::SUPER) && key.key == Code::F23)
            || key.key == Code::IntlBackslash
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = key;
        false
    }
}

pub fn register_key(app: &tauri::AppHandle, key: Shortcut) -> Result<(), String> {
    if is_hook_managed(key) {
        return crate::windows_capture_keys::ensure_hook_installed(app);
    }
    if app.global_shortcut().is_registered(key) {
        return Ok(());
    }
    app.global_shortcut().register(key).map_err(|_| {
        "Otra aplicacion usa ese atajo. Cierra la Whispera anterior o elige otro.".to_string()
    })?;
    #[cfg(target_os = "linux")]
    if let Err(error) = crate::linux::gnome_keys::register(key) {
        let _ = app.global_shortcut().unregister(key);
        return Err(error);
    }
    Ok(())
}

pub fn unregister_key(app: &tauri::AppHandle, key: Shortcut) -> Result<(), String> {
    if is_hook_managed(key) {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    crate::linux::gnome_keys::unregister(key)?;
    if app.global_shortcut().is_registered(key) {
        app.global_shortcut()
            .unregister(key)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn capture(app: &tauri::AppHandle, active: bool) -> Result<(), String> {
    let state = app.state::<Capture>();
    let _gate = state.gate.lock().map_err(|_| "Atajos ocupados")?;
    if active == state.active.load(Ordering::SeqCst) {
        return Ok(());
    }
    if active
        && !app
            .get_webview_window("main")
            .and_then(|w| w.is_focused().ok())
            .unwrap_or(false)
    {
        return Err("Enfoca el campo del atajo".into());
    }
    if active
        && (crate::screen::busy(app)
            || crate::health::busy(
                &app.state::<crate::engine::Engine>()
                    .recorder
                    .snapshot()
                    .phase,
            ))
    {
        return Err("Termina la grabacion antes de cambiar el atajo".into());
    }
    let store = app.state::<crate::storage::Store>();
    let settings: crate::storage::Settings = store.get("settings")?;
    let screen: crate::screen::Preferences = store.get("screen_preferences").unwrap_or_default();
    let values: Vec<_> = [
        settings.hotkey,
        screen.hotkey,
        screen.image_hotkey,
        crate::library::hotkey(app),
        crate::replay::hotkey(app),
    ]
    .into_iter()
    .chain(crate::dictation_options::hotkey_values(app))
    .filter(|key| !key.is_empty())
    .collect();
    state.active.store(true, Ordering::SeqCst);
    CHOOSING.store(true, Ordering::SeqCst);
    if active {
        // Native global shortcuts are consumed before a focused input sees them.
        // Temporarily release only Whispera's keys, including the current combo.
        for value in &values {
            let result = parse(value).and_then(|key| unregister_key(app, key));
            if let Err(error) = result {
                for value in &values {
                    let _ = register(app, value);
                }
                state.active.store(false, Ordering::SeqCst);
                CHOOSING.store(false, Ordering::SeqCst);
                return Err(error);
            }
        }
        #[cfg(target_os = "windows")]
        {
            if let Ok(handle) = capture_hook::start(app) {
                let mut slot = state.hook.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(previous) = slot.replace(handle) {
                    previous.stop();
                }
            }
        }
    } else {
        #[cfg(target_os = "windows")]
        {
            let previous = state.hook.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(handle) = previous {
                handle.stop();
            }
        }
        let mut failure = None;
        for value in &values {
            if let Err(error) = register(app, value) {
                failure = Some(error);
            }
        }
        state.active.store(false, Ordering::SeqCst);
        CHOOSING.store(false, Ordering::SeqCst);
        let _ = crate::sync_hotkeys(app);
        if let Some(error) = failure {
            return Err(error);
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn shortcut_capture(
    active: bool,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Configura el atajo desde Configuracion".into());
    }
    if active && !window.is_focused().map_err(|e| e.to_string())? {
        return Err("Enfoca el campo del atajo".into());
    }
    tauri::async_runtime::spawn_blocking(move || capture(&app, active))
        .await
        .map_err(|e| e.to_string())?
}

fn parse_named_shortcut(value: &str) -> Result<Shortcut, String> {
    if let Ok(shortcut) = Shortcut::from_str(value) {
        return Ok(shortcut);
    }
    // `global-hotkey` omits `IntlBackslash` (ISO `<`/`>` key) from `parse_key`,
    // even though `keyboard_types::Code::IntlBackslash` exists. Support it here.
    let tokens: Vec<&str> = value.split('+').map(str::trim).collect();
    if tokens.is_empty() || tokens.iter().any(|t| t.is_empty()) {
        return Err("Atajo invalido. Ejemplo: Control+Shift+Space".into());
    }
    let last = tokens.last().copied().unwrap_or_default();
    if !last.eq_ignore_ascii_case("IntlBackslash") {
        return Err("Atajo invalido. Ejemplo: Control+Shift+Space".into());
    }
    let mut mods = Modifiers::empty();
    for token in &tokens[..tokens.len() - 1] {
        match token.to_ascii_uppercase().as_str() {
            "CONTROL" | "CTRL" => mods |= Modifiers::CONTROL,
            "ALT" | "OPTION" => mods |= Modifiers::ALT,
            "SHIFT" => mods |= Modifiers::SHIFT,
            "SUPER" | "COMMAND" | "CMD" | "META" => mods |= Modifiers::SUPER,
            #[cfg(target_os = "macos")]
            "COMMANDORCONTROL" | "COMMANDORCTRL" | "CMDORCTRL" | "CMDORCONTROL" => {
                mods |= Modifiers::SUPER;
            }
            #[cfg(not(target_os = "macos"))]
            "COMMANDORCONTROL" | "COMMANDORCTRL" | "CMDORCTRL" | "CMDORCONTROL" => {
                mods |= Modifiers::CONTROL;
            }
            _ => return Err("Atajo invalido. Ejemplo: Control+Shift+Space".into()),
        }
    }
    Ok(Shortcut::new(Some(mods), Code::IntlBackslash))
}

pub fn parse(value: &str) -> Result<Shortcut, String> {
    if value.chars().count() != 1 {
        return parse_named_shortcut(value);
    }
    let character = value.chars().next().unwrap();
    #[cfg(not(windows))]
    return macos::parse_character(character);
    #[cfg(target_os = "windows")]
    parse_windows_character(character)
}

#[cfg(target_os = "windows")]
fn parse_windows_character(character: char) -> Result<Shortcut, String> {
    let code = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::VkKeyScanW(character as u16) };
    if code == -1 {
        return Err("Esa tecla no existe en la distribucion de Windows".into());
    }
    let key = code as u16 & 255;
    let name = match key {
        65..=90 => format!("Key{}", char::from_u32(key as u32).unwrap()),
        48..=57 => format!("Digit{}", char::from_u32(key as u32).unwrap()),
        32 => "Space".into(),
        186 => "Semicolon".into(),
        187 => "Equal".into(),
        188 => "Comma".into(),
        189 => "Minus".into(),
        190 => "Period".into(),
        191 => "Slash".into(),
        192 => "Backquote".into(),
        219 => "BracketLeft".into(),
        220 => "Backslash".into(),
        221 => "BracketRight".into(),
        222 => "Quote".into(),
        226 => "IntlBackslash".into(),
        _ => return Err("Usa un atajo como Control+Shift+Space".into()),
    };
    let flags = code as u16 >> 8;
    let mut parts = vec![];
    if flags & 2 != 0 {
        parts.push("Control");
    }
    if flags & 4 != 0 {
        parts.push("Alt");
    }
    if flags & 1 != 0 {
        parts.push("Shift");
    }
    parts.push(&name);
    parse_named_shortcut(&parts.join("+")).map_err(|_| "No se pudo registrar esa tecla".into())
}

pub fn register(app: &tauri::AppHandle, value: &str) -> Result<(), String> {
    let key = parse(value)?;
    register_key(app, key)
}

pub fn update(app: &tauri::AppHandle, old: &str, new: &str) -> Result<(), String> {
    register(app, new)?;
    if let (Ok(a), Ok(b)) = (parse(old), parse(new)) {
        if a != b {
            let _ = unregister_key(app, a);
        }
    }
    app.state::<crate::storage::Store>()
        .event("Atajo global registrado")?;
    Ok(())
}

#[tauri::command]
pub async fn save_all_shortcuts(
    app: tauri::AppHandle,
    voice: String,
    video: String,
    image: String,
    library: Option<String>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let library = library.unwrap_or_else(|| crate::library::hotkey(&app));
        let screen = app.state::<crate::screen::Screen>();
        let _screen_gate = screen.gate.lock().map_err(|_| "Captura ocupada")?;
        let engine = app.state::<crate::engine::Engine>();
        let _voice_gate = engine.gate.lock().map_err(|_| "Dictado ocupado")?;
        if crate::screen::busy(&app) || crate::health::busy(&engine.recorder.snapshot().phase) {
            return Err("Termina la grabacion antes de cambiar los atajos".into());
        }
        let next = [
            parse(&voice)?,
            parse(&video)?,
            parse(&image)?,
            parse(&library)?,
        ];
        let replay_key = crate::replay::hotkey(&app);
        if (!replay_key.is_empty() && next.contains(&parse(&replay_key)?))
            || next.contains(&parse("Escape")?)
            || next
                .iter()
                .enumerate()
                .any(|(i, key)| next[..i].contains(key))
        {
            return Err("Elegi cuatro atajos distintos. Escape se reserva para salir.".into());
        }
        crate::dictation_options::ensure_free(&app, &next)?;
        let store = app.state::<crate::storage::Store>();
        let mut settings: crate::storage::Settings = store.get("settings")?;
        let mut preferences: crate::screen::Preferences = store.get("screen_preferences")?;
        let mut library_preferences = crate::library::settings(&store)?;
        if !library_preferences.is_object() {
            library_preferences = serde_json::json!({});
        }
        // A stored key that no longer parses (for example after a keyboard layout
        // change) must not block replacing it; it simply has nothing to release.
        let old: Vec<Shortcut> = [
            settings.hotkey.as_str(),
            preferences.hotkey.as_str(),
            preferences.image_hotkey.as_str(),
            &crate::library::hotkey(&app),
        ]
        .into_iter()
        .filter_map(|value| parse(value).ok())
        .collect();
        let result = (|| -> Result<(), String> {
            for &key in &old {
                unregister_key(&app, key)?;
            }
            for key in next {
                register_key(&app, key).map_err(|_| {
                    "Otra aplicacion usa uno de esos atajos. Elegi otra combinacion.".to_string()
                })?;
            }
            settings.hotkey = voice;
            preferences.hotkey = video;
            preferences.image_hotkey = image;
            library_preferences["toggleHotkey"] = serde_json::json!(library);
            settings.validate()?;
            store.put_many(&[
                ("library_settings", library_preferences),
                (
                    "settings",
                    serde_json::to_value(&settings).map_err(|e| e.to_string())?,
                ),
                (
                    "screen_preferences",
                    serde_json::to_value(&preferences).map_err(|e| e.to_string())?,
                ),
            ])?;
            let _ = crate::sync_hotkeys(&app);
            Ok(())
        })();
        if result.is_err() {
            for key in next {
                let _ = unregister_key(&app, key);
            }
            for key in old {
                let _ = register_key(&app, key);
            }
            let _ = crate::sync_hotkeys(&app);
        }
        result
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(target_os = "windows")]
mod capture_hook {
    use super::{parse, CAPTURED_EVENT, CHOOSING};
    use std::sync::{
        atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU8, Ordering},
        mpsc, Mutex,
    };
    use tauri::Manager;
    use windows::Win32::{
        Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, MapVirtualKeyW, MAPVK_VK_TO_CHAR, VK_CONTROL, VK_ESCAPE,
                VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU,
                VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SNAPSHOT, VK_TAB,
            },
            WindowsAndMessaging::{
                CallNextHookEx, GetForegroundWindow, GetMessageW, PostThreadMessageW,
                SetWindowsHookExW, UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL,
                WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
            },
        },
    };

    const MOD_CTRL: u8 = 1 << 0;
    const MOD_ALT: u8 = 1 << 1;
    const MOD_SHIFT: u8 = 1 << 2;
    const MOD_SUPER: u8 = 1 << 3;

    static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
    static HELD_MODS: AtomicU8 = AtomicU8::new(0);
    static ALTGR_DOWN: AtomicBool = AtomicBool::new(false);
    static SWALLOW_UP: AtomicU32 = AtomicU32::new(0);
    static SENDER: Mutex<Option<mpsc::SyncSender<String>>> = Mutex::new(None);

    pub struct Handle {
        thread_id: u32,
        hook_thread: Option<std::thread::JoinHandle<()>>,
        emitter_thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Handle {
        pub fn stop(mut self) {
            MAIN_HWND.store(0, Ordering::SeqCst);
            HELD_MODS.store(0, Ordering::SeqCst);
            ALTGR_DOWN.store(false, Ordering::SeqCst);
            SWALLOW_UP.store(0, Ordering::SeqCst);
            if self.thread_id != 0 {
                unsafe {
                    let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(t) = self.hook_thread.take() {
                let _ = t.join();
            }
            if let Ok(mut slot) = SENDER.lock() {
                *slot = None;
            }
            if let Some(t) = self.emitter_thread.take() {
                let _ = t.join();
            }
        }
    }

    pub fn vk_to_code_name(vk: u32) -> Option<String> {
        match vk {
            0x41..=0x5A => Some(format!("Key{}", char::from_u32(vk)?)),
            0x30..=0x39 => Some(format!("Digit{}", char::from_u32(vk)?)),
            0x70..=0x87 => Some(format!("F{}", vk - 0x6F)),
            0x60..=0x69 => Some(format!("Numpad{}", vk - 0x60)),
            0x6A => Some("NumpadMultiply".into()),
            0x6B => Some("NumpadAdd".into()),
            0x6D => Some("NumpadSubtract".into()),
            0x6E => Some("NumpadDecimal".into()),
            0x6F => Some("NumpadDivide".into()),
            0x20 => Some("Space".into()),
            0x0D => Some("Enter".into()),
            0x08 => Some("Backspace".into()),
            0x09 => Some("Tab".into()),
            0x2E => Some("Delete".into()),
            0x2D => Some("Insert".into()),
            0x24 => Some("Home".into()),
            0x23 => Some("End".into()),
            0x21 => Some("PageUp".into()),
            0x22 => Some("PageDown".into()),
            0x25 => Some("ArrowLeft".into()),
            0x26 => Some("ArrowUp".into()),
            0x27 => Some("ArrowRight".into()),
            0x28 => Some("ArrowDown".into()),
            0x2C => Some("PrintScreen".into()),
            0x13 => Some("Pause".into()),
            0x14 => Some("CapsLock".into()),
            0x90 => Some("NumLock".into()),
            0x91 => Some("ScrollLock".into()),
            0xBA => Some("Semicolon".into()),
            0xBB => Some("Equal".into()),
            0xBC => Some("Comma".into()),
            0xBD => Some("Minus".into()),
            0xBE => Some("Period".into()),
            0xBF => Some("Slash".into()),
            0xC0 => Some("Backquote".into()),
            0xDB => Some("BracketLeft".into()),
            0xDC => Some("Backslash".into()),
            0xDD => Some("BracketRight".into()),
            0xDE => Some("Quote".into()),
            0xE2 => Some("IntlBackslash".into()),
            0xAD => Some("AudioVolumeMute".into()),
            0xAE => Some("AudioVolumeDown".into()),
            0xAF => Some("AudioVolumeUp".into()),
            0xB0 => Some("MediaTrackNext".into()),
            0xB1 => Some("MediaTrackPrevious".into()),
            0xB2 => Some("MediaStop".into()),
            0xB3 => Some("MediaPlayPause".into()),
            _ => None,
        }
    }

    fn is_oem_vk(vk: u32) -> bool {
        matches!(vk, 0xBA..=0xC0 | 0xDB..=0xDE | 0xE2)
    }

    /// Formats a captured virtual key + modifiers in the exact `eventHotkey` string format.
    /// Bare OEM keys preserve their layout character (e.g. `"|"`, `"{"`, `"<"`) when valid,
    /// matching `hotkey-capture.ts` and `shortcuts::parse`.
    pub fn format_vk_combo(
        vk: u32,
        ctrl: bool,
        alt: bool,
        shift: bool,
        super_key: bool,
        bare_char: Option<char>,
    ) -> Option<String> {
        let has_mods = ctrl || alt || shift || super_key;
        if !has_mods && is_oem_vk(vk) {
            if let Some(ch) = bare_char {
                if !ch.is_control() && ch != ' ' {
                    let s = ch.to_string();
                    if parse(&s).is_ok() {
                        return Some(s);
                    }
                }
            }
        }
        let code = vk_to_code_name(vk)?;
        let mut parts: Vec<&str> = Vec::with_capacity(5);
        if ctrl {
            parts.push("Control");
        }
        if alt {
            parts.push("Alt");
        }
        if shift {
            parts.push("Shift");
        }
        if super_key {
            parts.push("Super");
        }
        parts.push(&code);
        let formatted = parts.join("+");
        parse(&formatted).ok()?;
        Some(formatted)
    }

    fn layout_char(vk: u32) -> Option<char> {
        let mapped = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) };
        // High bit indicates a dead key; do not use dead-key chars as bare shortcuts.
        if mapped == 0 || (mapped & 0x8000_0000) != 0 {
            return None;
        }
        char::from_u32(mapped & 0xFFFF)
    }

    fn emit_captured(value: String) {
        if let Ok(guard) = SENDER.try_lock() {
            if let Some(sender) = guard.as_ref() {
                let _ = sender.try_send(value);
            }
        }
    }

    unsafe extern "system" fn hook_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if code != 0 || !CHOOSING.load(Ordering::Relaxed) {
            return CallNextHookEx(None, code, wp, lp);
        }
        let target_hwnd = MAIN_HWND.load(Ordering::Relaxed);
        if target_hwnd == 0 || GetForegroundWindow().0 as isize != target_hwnd {
            HELD_MODS.store(0, Ordering::Relaxed);
            ALTGR_DOWN.store(false, Ordering::Relaxed);
            SWALLOW_UP.store(0, Ordering::Relaxed);
            return CallNextHookEx(None, code, wp, lp);
        }

        let key = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        let message = wp.0 as u32;
        let is_down = [WM_KEYDOWN, WM_SYSKEYDOWN].contains(&message);
        let is_up = [WM_KEYUP, WM_SYSKEYUP].contains(&message);
        if !is_down && !is_up {
            return CallNextHookEx(None, code, wp, lp);
        }

        let vk = key.vkCode;
        // Track modifiers. Swallow Win keys so Copilot (Shift+Win+F23) and Win+*
        // never open the Start Menu or trigger Windows Shell shortcuts while capturing.
        match vk {
            x if x == u32::from(VK_LWIN.0) || x == u32::from(VK_RWIN.0) => {
                if is_down {
                    HELD_MODS.fetch_or(MOD_SUPER, Ordering::Relaxed);
                } else {
                    HELD_MODS.fetch_and(!MOD_SUPER, Ordering::Relaxed);
                }
                return LRESULT(1);
            }
            x if x == u32::from(VK_LCONTROL.0)
                || x == u32::from(VK_RCONTROL.0)
                || x == u32::from(VK_CONTROL.0) =>
            {
                if is_down {
                    HELD_MODS.fetch_or(MOD_CTRL, Ordering::Relaxed);
                } else {
                    HELD_MODS.fetch_and(!MOD_CTRL, Ordering::Relaxed);
                }
                return CallNextHookEx(None, code, wp, lp);
            }
            x if x == u32::from(VK_RMENU.0) => {
                let extended = (key.flags.0 & 0x01) != 0;
                if extended {
                    ALTGR_DOWN.store(is_down, Ordering::Relaxed);
                } else if is_down {
                    HELD_MODS.fetch_or(MOD_ALT, Ordering::Relaxed);
                } else {
                    HELD_MODS.fetch_and(!MOD_ALT, Ordering::Relaxed);
                }
                return CallNextHookEx(None, code, wp, lp);
            }
            x if x == u32::from(VK_LMENU.0) || x == u32::from(VK_MENU.0) => {
                if is_down {
                    HELD_MODS.fetch_or(MOD_ALT, Ordering::Relaxed);
                } else {
                    HELD_MODS.fetch_and(!MOD_ALT, Ordering::Relaxed);
                }
                return CallNextHookEx(None, code, wp, lp);
            }
            x if x == u32::from(VK_LSHIFT.0)
                || x == u32::from(VK_RSHIFT.0)
                || x == u32::from(VK_SHIFT.0) =>
            {
                if is_down {
                    HELD_MODS.fetch_or(MOD_SHIFT, Ordering::Relaxed);
                } else {
                    HELD_MODS.fetch_and(!MOD_SHIFT, Ordering::Relaxed);
                }
                return CallNextHookEx(None, code, wp, lp);
            }
            _ => {}
        }

        // Always let Escape cancel capture cleanly in HotkeyInput.
        if vk == u32::from(VK_ESCAPE.0) {
            return CallNextHookEx(None, code, wp, lp);
        }

        if ALTGR_DOWN.load(Ordering::Relaxed) {
            return CallNextHookEx(None, code, wp, lp);
        }

        let mods = HELD_MODS.load(Ordering::Relaxed);
        let ctrl = (mods & MOD_CTRL != 0) || GetAsyncKeyState(i32::from(VK_CONTROL.0)) < 0;
        let alt = (mods & MOD_ALT != 0) || GetAsyncKeyState(i32::from(VK_MENU.0)) < 0;
        let shift = (mods & MOD_SHIFT != 0) || GetAsyncKeyState(i32::from(VK_SHIFT.0)) < 0;
        let super_key = (mods & MOD_SUPER != 0)
            || GetAsyncKeyState(i32::from(VK_LWIN.0)) < 0
            || GetAsyncKeyState(i32::from(VK_RWIN.0)) < 0;

        // Keep bare Tab (focus navigation) and Alt+Tab (window switching) untouched.
        if vk == u32::from(VK_TAB.0)
            && ((!ctrl && !alt && !shift && !super_key) || (alt && !ctrl && !shift && !super_key))
        {
            return CallNextHookEx(None, code, wp, lp);
        }

        if is_up {
            if SWALLOW_UP.load(Ordering::Relaxed) == vk {
                SWALLOW_UP.store(0, Ordering::Relaxed);
                return LRESULT(1);
            }
            // Some Windows setups deliver only KEYUP for PrintScreen.
            if vk == u32::from(VK_SNAPSHOT.0) {
                if let Some(formatted) =
                    format_vk_combo(vk, ctrl, alt, shift, super_key, None)
                {
                    emit_captured(formatted);
                    return LRESULT(1);
                }
            }
            return CallNextHookEx(None, code, wp, lp);
        }

        // Key repeat while holding the same captured key: swallow without emitting twice.
        if SWALLOW_UP.load(Ordering::Relaxed) == vk {
            return LRESULT(1);
        }

        let bare_char = if !ctrl && !alt && !shift && !super_key && is_oem_vk(vk) {
            layout_char(vk)
        } else {
            None
        };
        if let Some(formatted) = format_vk_combo(vk, ctrl, alt, shift, super_key, bare_char) {
            SWALLOW_UP.store(vk, Ordering::Relaxed);
            emit_captured(formatted);
            return LRESULT(1);
        }

        CallNextHookEx(None, code, wp, lp)
    }

    pub fn start(app: &tauri::AppHandle) -> Result<Handle, String> {
        let hwnd = app
            .get_webview_window("main")
            .and_then(|w| w.hwnd().ok())
            .map(|h| h.0 as isize)
            .ok_or_else(|| "Ventana de Configuracion no disponible".to_string())?;
        MAIN_HWND.store(hwnd, Ordering::SeqCst);
        HELD_MODS.store(0, Ordering::SeqCst);
        ALTGR_DOWN.store(false, Ordering::SeqCst);
        SWALLOW_UP.store(0, Ordering::SeqCst);

        let (tx, rx) = mpsc::sync_channel::<String>(8);
        *SENDER.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);

        let emitter_app = app.clone();
        let emitter_thread = std::thread::Builder::new()
            .name("whispera-shortcut-capture-emit".into())
            .spawn(move || {
                while let Ok(shortcut) = rx.recv() {
                    let _ = tauri::Emitter::emit_to(&emitter_app, "main", CAPTURED_EVENT, shortcut);
                }
            })
            .map_err(|e| e.to_string())?;

        let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, String>>();
        let hook_thread = std::thread::Builder::new()
            .name("whispera-shortcut-capture-hook".into())
            .spawn(move || unsafe {
                let tid = GetCurrentThreadId();
                let module = GetModuleHandleW(None).map(|v| HINSTANCE(v.0));
                let installed = module
                    .and_then(|m| SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), Some(m), 0));
                match installed {
                    Ok(handle) => {
                        let _ = ready_tx.send(Ok(tid));
                        let mut msg = MSG::default();
                        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {}
                        let _ = UnhookWindowsHookEx(handle);
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(format!(
                            "No se pudo activar la captura de atajos: {error}"
                        )));
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        match ready_rx.recv_timeout(std::time::Duration::from_secs(2)) {
            Ok(Ok(thread_id)) => Ok(Handle {
                thread_id,
                hook_thread: Some(hook_thread),
                emitter_thread: Some(emitter_thread),
            }),
            Ok(Err(error)) => {
                *SENDER.lock().unwrap_or_else(|e| e.into_inner()) = None;
                let _ = hook_thread.join();
                let _ = emitter_thread.join();
                Err(error)
            }
            Err(error) => {
                *SENDER.lock().unwrap_or_else(|e| e.into_inner()) = None;
                let _ = emitter_thread.join();
                Err(error.to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_print_screen_copilot_and_intl_backslash() {
        let print = parse("PrintScreen").expect("bare PrintScreen");
        assert_eq!(print.key, Code::PrintScreen);
        assert!(print.mods.is_empty());

        let copilot = parse("Shift+Super+F23").expect("Copilot key");
        assert_eq!(copilot.key, Code::F23);
        assert_eq!(copilot.mods, Modifiers::SHIFT | Modifiers::SUPER);

        let intl = parse("IntlBackslash").expect("bare IntlBackslash");
        assert_eq!(intl.key, Code::IntlBackslash);
        assert!(intl.mods.is_empty());

        let intl_ctrl = parse("Control+IntlBackslash").expect("modified IntlBackslash");
        assert_eq!(intl_ctrl.key, Code::IntlBackslash);
        assert_eq!(intl_ctrl.mods, Modifiers::CONTROL);

        #[cfg(target_os = "windows")]
        {
            assert!(is_hook_managed(print));
            assert!(is_hook_managed(copilot));
            assert!(is_hook_managed(intl));
            assert!(is_hook_managed(intl_ctrl));
            assert!(!is_hook_managed(parse("Alt+PrintScreen").unwrap()));
            assert!(!is_hook_managed(parse("Alt+KeyC").unwrap()));
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn capture_hook_formats_event_hotkey_strings() {
        use capture_hook::format_vk_combo;
        assert_eq!(
            format_vk_combo(0x2C, false, false, false, false, None).as_deref(),
            Some("PrintScreen")
        );
        assert_eq!(
            format_vk_combo(0x86, false, false, true, true, None).as_deref(),
            Some("Shift+Super+F23")
        );
        assert_eq!(
            format_vk_combo(0x41, true, true, false, false, None).as_deref(),
            Some("Control+Alt+KeyA")
        );
        assert_eq!(
            format_vk_combo(0xE2, false, false, false, false, None).as_deref(),
            Some("IntlBackslash")
        );
        assert_eq!(
            format_vk_combo(0xE2, true, false, false, false, Some('<')).as_deref(),
            Some("Control+IntlBackslash")
        );
    }
}
