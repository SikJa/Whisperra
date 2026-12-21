//! Automatic Windows low-level keyboard routing for shortcuts that RegisterHotKey /
//! global-hotkey cannot own reliably: bare PrintScreen (often owned by Snipping Tool),
//! the Copilot key (Shift+Win+F23, owned by Windows Shell), and IntlBackslash (VK_OEM_102,
//! omitted from global-hotkey's Windows VK table).
//!
//! No Windows Registry edits, no keyboard logging, no polling. When no configured shortcut
//! uses a hook-managed key (or Whispera exits), all keys pass straight through to Windows.
#[cfg(target_os = "windows")]
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    mpsc, OnceLock,
};
use tauri::Manager;
use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut};
#[cfg(target_os = "windows")]
use windows::Win32::{
    Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetTickCount64},
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_CONTROL, VK_F23, VK_LWIN, VK_MENU, VK_OEM_102, VK_RWIN, VK_SHIFT,
            VK_SNAPSHOT, VK_Y, VK_Z,
        },
        WindowsAndMessaging::{
            CallNextHookEx, GetMessageW, SetWindowsHookExW, UnhookWindowsHookEx, KBDLLHOOKSTRUCT,
            MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
        },
    },
};

const SETTING: &str = "windows_capture_shortcuts";

#[cfg(target_os = "windows")]
static PRINT_ACTIVE: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "windows")]
static COPILOT_ACTIVE: AtomicBool = AtomicBool::new(false);
/// 16-bit mask of modifier combinations (bit `0..16`: ctrl=1, alt=2, shift=4, win=8)
/// currently bound to `Code::IntlBackslash` (VK_OEM_102).
#[cfg(target_os = "windows")]
static INTL_MASK: AtomicU32 = AtomicU32::new(0);
#[cfg(target_os = "windows")]
static EDITOR_CAN_UNDO: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "windows")]
static EDITOR_CAN_REDO: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "windows")]
static HELD_UNDO: AtomicU32 = AtomicU32::new(0);
#[cfg(target_os = "windows")]
static HELD: AtomicU32 = AtomicU32::new(0);
/// Monotonic 64-bit Windows uptime of the last accepted Print Screen, plus one.
#[cfg(target_os = "windows")]
static LAST_PRINT: AtomicU64 = AtomicU64::new(0);
#[cfg(target_os = "windows")]
static LAST_PRINT_DOWN: AtomicU64 = AtomicU64::new(0);
/// Print Screen presses closer than this to the previous one are swallowed: a fast
/// double tap opens one selection, not two in a row.
#[cfg(target_os = "windows")]
const PRINT_DEBOUNCE_MS: u64 = 150;
#[cfg(target_os = "windows")]
const LOST_RELEASE_TIMEOUT_MS: u64 = 5_000;
#[cfg(target_os = "windows")]
static SENDER: OnceLock<mpsc::SyncSender<HookEvent>> = OnceLock::new();
#[cfg(target_os = "windows")]
static PRESS_SEQUENCE: AtomicU64 = AtomicU64::new(0);
#[cfg(target_os = "windows")]
static DROPPED_DIAGNOSTICS: AtomicU32 = AtomicU32::new(0);
#[cfg(target_os = "windows")]
static STARTED: OnceLock<Result<(), String>> = OnceLock::new();

#[cfg(target_os = "windows")]
#[derive(Clone, Copy)]
enum HookEvent {
    Print {
        id: u64,
        clock: u64,
        event_delay: u32,
        gap: Option<u64>,
        edge: &'static str,
        outcome: &'static str,
    },
    PrintReleased,
    Shortcut {
        shortcut: Shortcut,
        released: bool,
    },
    EditorUndo {
        redo: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
enum UndoIntercept {
    Undo,
    Redo,
    Swallow,
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn classify_editor_undo(
    vk: u32,
    ctrl: bool,
    alt: bool,
    shift: bool,
    win: bool,
    can_undo: bool,
    can_redo: bool,
) -> Option<UndoIntercept> {
    if (!can_undo && !can_redo) || !ctrl || alt || win {
        return None;
    }
    match (vk, shift) {
        (0x5A, false) => Some(if can_undo {
            UndoIntercept::Undo
        } else {
            UndoIntercept::Swallow
        }),
        (0x5A, true) | (0x59, false) => Some(if can_redo {
            UndoIntercept::Redo
        } else {
            UndoIntercept::Swallow
        }),
        _ => None,
    }
}

/// Pure summary of which hook-managed routes are needed for the active shortcuts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HookRoutes {
    pub print_screen: bool,
    pub copilot: bool,
    pub intl_mask: u32,
}

impl HookRoutes {
    pub fn any(self) -> bool {
        self.print_screen || self.copilot || self.intl_mask != 0
    }
}

fn modifier_bits(mods: Modifiers) -> u32 {
    let mut bits = 0u32;
    if mods.contains(Modifiers::CONTROL) {
        bits |= 1;
    }
    if mods.contains(Modifiers::ALT) {
        bits |= 2;
    }
    if mods.contains(Modifiers::SHIFT) {
        bits |= 4;
    }
    if mods.contains(Modifiers::SUPER) || mods.contains(Modifiers::META) {
        bits |= 8;
    }
    bits
}

fn modifiers_from_flags(ctrl: bool, alt: bool, shift: bool, win: bool) -> Modifiers {
    let mut mods = Modifiers::empty();
    if ctrl {
        mods |= Modifiers::CONTROL;
    }
    if alt {
        mods |= Modifiers::ALT;
    }
    if shift {
        mods |= Modifiers::SHIFT;
    }
    if win {
        mods |= Modifiers::SUPER;
    }
    mods
}

pub fn routes_for(hotkeys: &[Shortcut]) -> HookRoutes {
    let mut routes = HookRoutes::default();
    for &key in hotkeys {
        if key.mods.is_empty() && key.key == Code::PrintScreen {
            routes.print_screen = true;
        } else if key.mods == (Modifiers::SHIFT | Modifiers::SUPER) && key.key == Code::F23 {
            routes.copilot = true;
        } else if key.key == Code::IntlBackslash {
            routes.intl_mask |= 1u32 << modifier_bits(key.mods);
        }
    }
    routes
}

#[cfg(target_os = "windows")]
fn print_edge(key_up: bool, held: bool, physically_down: bool, down_age: u64) -> Option<&'static str> {
    let still_held = held && down_age < LOST_RELEASE_TIMEOUT_MS;
    match (key_up, still_held, physically_down) {
        (true, true, _) | (false, true, true) => None,
        (true, false, _) => Some("soltado sin bajada"),
        (false, true, false) => Some("bajada recuperada"),
        (false, false, _) => Some("bajada"),
    }
}

#[cfg(target_os = "windows")]
fn queue_event(event: HookEvent) {
    if !SENDER.get().is_some_and(|sender| sender.try_send(event).is_ok()) {
        DROPPED_DIAGNOSTICS.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(target_os = "windows")]
fn print_diagnostic(
    clock: u64,
    native_tick: u32,
    edge: &'static str,
    outcome: &'static str,
    gap: Option<u64>,
) {
    let id = PRESS_SEQUENCE.fetch_add(1, Ordering::Relaxed) + 1;
    queue_event(HookEvent::Print {
        id,
        clock,
        edge,
        outcome,
        gap,
        event_delay: (clock as u32).wrapping_sub(native_tick),
    });
}

#[cfg(target_os = "windows")]
const HELD_PRINT: u32 = 1 << 0;
#[cfg(target_os = "windows")]
const HELD_COPILOT: u32 = 1 << 1;
#[cfg(target_os = "windows")]
const HELD_INTL_SHIFT: u32 = 2;

#[cfg(target_os = "windows")]
unsafe extern "system" fn hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code != 0 {
        return CallNextHookEx(None, code, wp, lp);
    }
    let key = &*(lp.0 as *const KBDLLHOOKSTRUCT);
    // Leave synthetic input from accessibility tools alone.
    if key.flags.0 & 0x10 != 0 {
        return CallNextHookEx(None, code, wp, lp);
    }
    let message = wp.0 as u32;
    let up = [WM_KEYUP, WM_SYSKEYUP].contains(&message);
    let is_down = [WM_KEYDOWN, WM_SYSKEYDOWN].contains(&message);
    if !up && !is_down {
        return CallNextHookEx(None, code, wp, lp);
    }

    // 1) Bare PrintScreen (VK_SNAPSHOT)
    if key.vkCode == u32::from(VK_SNAPSHOT.0) {
        let held = if up {
            HELD.fetch_and(!HELD_PRINT, Ordering::Relaxed)
        } else {
            HELD.load(Ordering::Relaxed)
        } & HELD_PRINT
            != 0;
        if !PRINT_ACTIVE.load(Ordering::Relaxed) {
            return if up && held {
                LRESULT(1)
            } else {
                CallNextHookEx(None, code, wp, lp)
            };
        }
        if crate::shortcuts::CHOOSING.load(Ordering::Relaxed) {
            return CallNextHookEx(None, code, wp, lp);
        }
        let clock = GetTickCount64();
        let down_age = clock.saturating_sub(LAST_PRINT_DOWN.load(Ordering::Relaxed));
        // WH_KEYBOARD_LL runs before the asynchronous state changes for this edge.
        let prior_down = !up && held && GetAsyncKeyState(VK_SNAPSHOT.0.into()) < 0;
        let Some(edge) = print_edge(up, held, prior_down, down_age) else {
            if up && held {
                queue_event(HookEvent::PrintReleased);
            }
            return LRESULT(1);
        };
        let modified = [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
            .into_iter()
            .any(|vk| GetAsyncKeyState(vk.0.into()) < 0);
        // Only intercept bare PrintScreen; leave Win+PrintScreen / Alt+PrintScreen to Windows.
        if modified {
            return CallNextHookEx(None, code, wp, lp);
        }
        let gap = LAST_PRINT
            .load(Ordering::Relaxed)
            .checked_sub(1)
            .map(|last| clock.saturating_sub(last));
        if is_down {
            LAST_PRINT_DOWN.store(clock, Ordering::Relaxed);
            HELD.fetch_or(HELD_PRINT, Ordering::Relaxed);
        }
        if gap.is_some_and(|gap| gap < PRINT_DEBOUNCE_MS) {
            print_diagnostic(clock, key.time, edge, "debounce", gap);
        } else {
            LAST_PRINT.store(clock.saturating_add(1), Ordering::Relaxed);
            print_diagnostic(clock, key.time, edge, "encolada", gap);
        }
        return LRESULT(1);
    }

    // 2) Copilot key (Shift+Win+F23)
    if key.vkCode == u32::from(VK_F23.0) {
        if up {
            if HELD.fetch_and(!HELD_COPILOT, Ordering::Relaxed) & HELD_COPILOT != 0 {
                let shortcut = Shortcut::new(Some(Modifiers::SHIFT | Modifiers::SUPER), Code::F23);
                queue_event(HookEvent::Shortcut {
                    shortcut,
                    released: true,
                });
                return LRESULT(1);
            }
            return CallNextHookEx(None, code, wp, lp);
        }
        if !COPILOT_ACTIVE.load(Ordering::Relaxed) || crate::shortcuts::CHOOSING.load(Ordering::Relaxed) {
            return CallNextHookEx(None, code, wp, lp);
        }
        let down = |vk: u16| GetAsyncKeyState(i32::from(vk)) < 0;
        let ctrl = down(VK_CONTROL.0);
        let alt = down(VK_MENU.0);
        let shift = down(VK_SHIFT.0);
        let win = down(VK_LWIN.0) || down(VK_RWIN.0);
        if shift && win && !ctrl && !alt {
            if HELD.fetch_or(HELD_COPILOT, Ordering::Relaxed) & HELD_COPILOT == 0 {
                let shortcut = Shortcut::new(Some(Modifiers::SHIFT | Modifiers::SUPER), Code::F23);
                queue_event(HookEvent::Shortcut {
                    shortcut,
                    released: false,
                });
            }
            return LRESULT(1);
        }
        return CallNextHookEx(None, code, wp, lp);
    }

    // 3) IntlBackslash (VK_OEM_102, '<' / '>' on ISO keyboards)
    if key.vkCode == u32::from(VK_OEM_102.0) {
        let intl_held_mask = 0xFFFFu32 << HELD_INTL_SHIFT;
        if up {
            let prev = HELD.fetch_and(!intl_held_mask, Ordering::Relaxed) & intl_held_mask;
            if prev != 0 {
                let bits = prev >> HELD_INTL_SHIFT;
                for m in 0..16u32 {
                    if bits & (1 << m) != 0 {
                        let mods = modifiers_from_flags(m & 1 != 0, m & 2 != 0, m & 4 != 0, m & 8 != 0);
                        queue_event(HookEvent::Shortcut {
                            shortcut: Shortcut::new(Some(mods), Code::IntlBackslash),
                            released: true,
                        });
                    }
                }
                return LRESULT(1);
            }
            return CallNextHookEx(None, code, wp, lp);
        }
        let configured = INTL_MASK.load(Ordering::Relaxed);
        if configured == 0 || crate::shortcuts::CHOOSING.load(Ordering::Relaxed) {
            return CallNextHookEx(None, code, wp, lp);
        }
        let down = |vk: u16| GetAsyncKeyState(i32::from(vk)) < 0;
        let ctrl = down(VK_CONTROL.0);
        let alt = down(VK_MENU.0);
        let shift = down(VK_SHIFT.0);
        let win = down(VK_LWIN.0) || down(VK_RWIN.0);
        let mods = modifiers_from_flags(ctrl, alt, shift, win);
        let mod_bit = 1u32 << modifier_bits(mods);
        if configured & mod_bit != 0 {
            let held_bit = mod_bit << HELD_INTL_SHIFT;
            if HELD.fetch_or(held_bit, Ordering::Relaxed) & held_bit == 0 {
                queue_event(HookEvent::Shortcut {
                    shortcut: Shortcut::new(Some(mods), Code::IntlBackslash),
                    released: false,
                });
            }
            return LRESULT(1);
        }
        return CallNextHookEx(None, code, wp, lp);
    }

    // 4) Global annotation Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y while capture drawings exist
    if key.vkCode == u32::from(VK_Z.0) || key.vkCode == u32::from(VK_Y.0) {
        let undo_bit = if key.vkCode == u32::from(VK_Z.0) { 1u32 } else { 2u32 };
        if up {
            if HELD_UNDO.fetch_and(!undo_bit, Ordering::Relaxed) & undo_bit != 0 {
                return LRESULT(1);
            }
            return CallNextHookEx(None, code, wp, lp);
        }
        let can_undo = EDITOR_CAN_UNDO.load(Ordering::Relaxed);
        let can_redo = EDITOR_CAN_REDO.load(Ordering::Relaxed);
        if (can_undo || can_redo) && !crate::shortcuts::CHOOSING.load(Ordering::Relaxed) {
            let down = |vk: u16| GetAsyncKeyState(i32::from(vk)) < 0;
            let ctrl = down(VK_CONTROL.0);
            let alt = down(VK_MENU.0);
            let shift = down(VK_SHIFT.0);
            let win = down(VK_LWIN.0) || down(VK_RWIN.0);
            if let Some(action) =
                classify_editor_undo(key.vkCode, ctrl, alt, shift, win, can_undo, can_redo)
            {
                HELD_UNDO.fetch_or(undo_bit, Ordering::Relaxed);
                match action {
                    UndoIntercept::Undo => queue_event(HookEvent::EditorUndo { redo: false }),
                    UndoIntercept::Redo => queue_event(HookEvent::EditorUndo { redo: true }),
                    UndoIntercept::Swallow => {}
                }
                return LRESULT(1);
            }
        }
    }

    CallNextHookEx(None, code, wp, lp)
}

#[cfg(target_os = "windows")]
pub fn ensure_hook_installed(app: &tauri::AppHandle) -> Result<(), String> {
    STARTED
        .get_or_init(|| {
            let (sender, receiver) = mpsc::sync_channel(16);
            let _ = SENDER.set(sender);
            let worker_app = app.clone();
            std::thread::Builder::new()
                .name("whispera-capture-shortcuts".into())
                .spawn(move || {
                    unsafe {
                        use windows::Win32::System::Threading::{
                            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
                        };
                        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                    }
                    while let Ok(event) = receiver.recv() {
                        match event {
                            HookEvent::Print {
                                id,
                                clock,
                                event_delay,
                                gap,
                                edge,
                                outcome,
                            } => {
                                let store = worker_app.state::<crate::storage::Store>();
                                let queue_ms = unsafe { GetTickCount64() }.saturating_sub(clock);
                                let gap = gap.map_or_else(|| "primera".into(), |ms| ms.to_string());
                                let lost = DROPPED_DIAGNOSTICS.swap(0, Ordering::Relaxed);
                                let _ = store.event(&format!(
                                    "Impr Pant #{id}: hook {edge}, {outcome}; anterior {gap} ms; demoras hook {event_delay} ms, cola {queue_ms} ms; descartes de cola {lost}"
                                ));
                                if outcome == "encolada" && PRINT_ACTIVE.load(Ordering::Relaxed) {
                                    crate::dispatch_shortcut_pressed(
                                        &worker_app,
                                        Shortcut::new(None, Code::PrintScreen),
                                        Some(id),
                                    );
                                }
                            }
                            HookEvent::PrintReleased => {
                                if PRINT_ACTIVE.load(Ordering::Relaxed) {
                                    crate::dispatch_shortcut_released(
                                        &worker_app,
                                        Shortcut::new(None, Code::PrintScreen),
                                    );
                                }
                            }
                            HookEvent::Shortcut { shortcut, released } => {
                                if released {
                                    crate::dispatch_shortcut_released(&worker_app, shortcut);
                                } else {
                                    crate::dispatch_shortcut_pressed(&worker_app, shortcut, None);
                                }
                            }
                            HookEvent::EditorUndo { redo } => {
                                crate::screen_editor::dispatch_global_undo(&worker_app, redo);
                            }
                        }
                    }
                })
                .map_err(|e| e.to_string())?;
            let (ready, result) = mpsc::channel();
            std::thread::Builder::new()
                .name("whispera-capture-keyboard".into())
                .spawn(move || unsafe {
                    // Windows skips a low-level hook that answers late and the key goes
                    // elsewhere: on a busy PC this thread must run first. Its work per key
                    // is a few atomic operations, so a high priority costs nothing.
                    {
                        use windows::Win32::System::Threading::{
                            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
                        };
                        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
                    }
                    let module = GetModuleHandleW(None).map(|value| HINSTANCE(value.0));
                    let installed = module.and_then(|module| {
                        SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), Some(module), 0)
                    });
                    match installed {
                        Ok(handle) => {
                            let _ = ready.send(Ok(()));
                            let mut message = MSG::default();
                            while GetMessageW(&mut message, None, 0, 0).0 > 0 {}
                            let _ = UnhookWindowsHookEx(handle);
                        }
                        Err(error) => {
                            let _ = ready.send(Err(format!(
                                "Windows no permitio registrar el atajo especial: {error}"
                            )));
                        }
                    }
                })
                .map_err(|e| e.to_string())?;
            result
                .recv_timeout(std::time::Duration::from_secs(2))
                .map_err(|e| e.to_string())?
        })
        .clone()
}

#[cfg(not(target_os = "windows"))]
pub fn ensure_hook_installed(_app: &tauri::AppHandle) -> Result<(), String> {
    Ok(())
}

/// Synchronizes the hook-managed routes with the currently configured shortcuts.
/// Automatically claims bare `PrintScreen` / Copilot (`Shift+Super+F23`) / `IntlBackslash`
/// whenever assigned to any Whispera shortcut, and releases them immediately when changed away.
pub fn sync_routes(app: &tauri::AppHandle, hotkeys: &[Shortcut]) {
    let routes = routes_for(hotkeys);
    #[cfg(target_os = "windows")]
    {
        if routes.any() {
            if let Err(error) = ensure_hook_installed(app) {
                let _ = app.state::<crate::storage::Store>().event(&error);
                return;
            }
        }
        PRINT_ACTIVE.store(routes.print_screen, Ordering::SeqCst);
        COPILOT_ACTIVE.store(routes.copilot, Ordering::SeqCst);
        INTL_MASK.store(routes.intl_mask, Ordering::SeqCst);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, routes);
    }
}

/// Enables or disables global Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y interception while a live
/// capture editor session has annotation history (`canUndo` or `canRedo`).
pub fn sync_editor_undo(app: &tauri::AppHandle, can_undo: bool, can_redo: bool) {
    #[cfg(target_os = "windows")]
    {
        if can_undo || can_redo {
            if let Err(error) = ensure_hook_installed(app) {
                let _ = app.state::<crate::storage::Store>().event(&error);
                return;
            }
        }
        EDITOR_CAN_UNDO.store(can_undo, Ordering::SeqCst);
        EDITOR_CAN_REDO.store(can_redo, Ordering::SeqCst);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, can_undo, can_redo);
    }
}

pub fn start(app: &tauri::AppHandle) {
    let _ = crate::sync_hotkeys(app);
}

// Legacy commands kept as harmless compatibility for older frontends or stored settings.
#[tauri::command]
pub fn windows_capture_shortcuts(
    store: tauri::State<crate::storage::Store>,
) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    return Ok(store.get::<bool>(SETTING).unwrap_or(false));
    #[cfg(not(target_os = "windows"))]
    {
        let _ = store;
        Ok(false)
    }
}

#[tauri::command]
pub fn save_windows_capture_shortcuts(enabled: bool, app: tauri::AppHandle) -> Result<(), String> {
    let _ = app.state::<crate::storage::Store>().put(SETTING, &enabled);
    let _ = crate::sync_hotkeys(&app);
    Ok(())
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    #[test]
    fn native_hook_can_install_without_blocking_or_remapping_keys() {
        unsafe extern "system" fn pass(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            CallNextHookEx(None, code, wp, lp)
        }
        std::thread::spawn(|| unsafe {
            let module = GetModuleHandleW(None).unwrap();
            let handle =
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(pass), Some(HINSTANCE(module.0)), 0)
                    .unwrap();
            UnhookWindowsHookEx(handle).unwrap();
        })
        .join()
        .unwrap();
    }
    #[test]
    fn print_screen_handles_release_only_and_recovers_from_a_lost_release() {
        assert!(print_edge(false, false, false, 0).is_some());
        assert!(print_edge(false, true, true, 220).is_none());
        assert!(print_edge(true, true, true, 220).is_none());
        assert!(print_edge(true, false, true, 0).is_some());
        assert!(print_edge(false, true, false, 300_000).is_some());
        assert!(print_edge(true, true, true, 600_000).is_some());
    }
    #[test]
    fn routes_detect_only_configured_hook_managed_shortcuts() {
        assert_eq!(routes_for(&[]), HookRoutes::default());
        let print = Shortcut::new(None, Code::PrintScreen);
        let mod_print = Shortcut::new(Some(Modifiers::ALT), Code::PrintScreen);
        let copilot = Shortcut::new(Some(Modifiers::SHIFT | Modifiers::SUPER), Code::F23);
        let intl_bare = Shortcut::new(None, Code::IntlBackslash);
        let intl_ctrl = Shortcut::new(Some(Modifiers::CONTROL), Code::IntlBackslash);

        // Modified PrintScreen stays with global_shortcut, not bare hook.
        assert!(!routes_for(&[mod_print]).print_screen);
        let combined = routes_for(&[print, copilot, intl_bare, intl_ctrl]);
        assert!(combined.print_screen);
        assert!(combined.copilot);
        assert_eq!(combined.intl_mask, (1 << 0) | (1 << 1));
    }
    #[test]
    fn editor_undo_only_intercepts_when_capture_history_exists() {
        // No annotation history: always pass through to the active app.
        assert_eq!(classify_editor_undo(0x5A, true, false, false, false, false, false), None);
        assert_eq!(classify_editor_undo(0x5A, true, false, true, false, false, false), None);
        assert_eq!(classify_editor_undo(0x59, true, false, false, false, false, false), None);

        // With undo history: Ctrl+Z dispatches Undo; Ctrl+Shift+Z / Ctrl+Y swallow without redo.
        assert_eq!(
            classify_editor_undo(0x5A, true, false, false, false, true, false),
            Some(UndoIntercept::Undo)
        );
        assert_eq!(
            classify_editor_undo(0x5A, true, false, true, false, true, false),
            Some(UndoIntercept::Swallow)
        );
        assert_eq!(
            classify_editor_undo(0x59, true, false, false, false, true, false),
            Some(UndoIntercept::Swallow)
        );

        // With redo history: Ctrl+Shift+Z and Ctrl+Y dispatch Redo.
        assert_eq!(
            classify_editor_undo(0x5A, true, false, true, false, false, true),
            Some(UndoIntercept::Redo)
        );
        assert_eq!(
            classify_editor_undo(0x59, true, false, false, false, false, true),
            Some(UndoIntercept::Redo)
        );
        assert_eq!(
            classify_editor_undo(0x5A, true, false, false, false, false, true),
            Some(UndoIntercept::Swallow)
        );

        // Plain typing, AltGr, Win chords, and unrelated keys pass through.
        assert_eq!(classify_editor_undo(0x5A, false, false, false, false, true, true), None);
        assert_eq!(classify_editor_undo(0x5A, true, true, false, false, true, true), None);
        assert_eq!(classify_editor_undo(0x5A, true, false, false, true, true, true), None);
        assert_eq!(classify_editor_undo(0x59, true, false, true, false, true, true), None);
        assert_eq!(classify_editor_undo(0x43, true, false, false, false, true, true), None);
    }
}
