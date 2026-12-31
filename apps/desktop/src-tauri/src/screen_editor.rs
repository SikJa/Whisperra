//! Unified capture overlay (frame + ink in `screen-select-<monitor>`) and separate
//! protected tools window (`screen-tools`): annotations enter the video; controls do not.
use crate::screen::{self, Rect, Region};
use crate::capture_session as session;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::DialogExt;

#[derive(Clone, Serialize)]
pub struct Context {
    pub id: String,
    pub kind: String,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
    pub frame_color: String,
    pub hud_scale: f64,
    pub hud_above: bool,
    pub rect: Rect,
    pub monitor_width: f64,
    pub monitor_height: f64,
    pub source_label: String,
    /// True when the full-monitor selector window renders both EditableCaptureFrame and
    /// embedded ScreenInk; false on Windows native image mode where the selector window
    /// sits directly at `region` over the native frozen backdrop.
    pub embedded_ink: bool,
}
#[derive(Default)]
pub struct Editor {
    windows: Mutex<()>,
    warming: AtomicBool,
    opening: Mutex<Option<(Instant, std::collections::HashSet<String>)>>,
    configured: AtomicBool,
    dragging: AtomicBool,
    // While a tools panel (color, shapes…) is open the window is wider than the rail.
    panel_open: AtomicBool,
    compact: AtomicBool,
    has_marks: AtomicBool,
    can_undo: AtomicBool,
    can_redo: AtomicBool,
    tool: Mutex<String>,
    docks: Mutex<crate::capture_docks::Docks>,
    context: Mutex<Option<Context>>,
    region: Mutex<Option<Region>>,
    monitor: Mutex<Option<Region>>,
    image: Mutex<Vec<u8>>,
    raw_image: Mutex<Option<image::RgbaImage>>,
    feedback: Mutex<serde_json::Value>,
}
impl Editor {
    fn clear(&self) {
        self.configured.store(false,Ordering::SeqCst);
        self.dragging.store(false,Ordering::SeqCst);
        self.panel_open.store(false,Ordering::SeqCst);
        self.compact.store(false,Ordering::SeqCst);
        self.has_marks.store(false,Ordering::SeqCst);
        self.can_undo.store(false,Ordering::SeqCst);
        self.can_redo.store(false,Ordering::SeqCst);
        if let Ok(mut tool)=self.tool.lock(){*tool="pointer".into();}
        if let Ok(mut value)=self.docks.lock(){*value=Default::default();}
        if let Ok(mut value)=self.context.lock(){*value=None;}
        if let Ok(mut bytes)=self.image.lock(){*bytes=Vec::new();}
        if let Ok(mut raw)=self.raw_image.lock(){*raw=None;}
        if let Ok(mut region)=self.region.lock(){*region=None;}
        if let Ok(mut monitor)=self.monitor.lock(){*monitor=None;}
        if let Ok(mut feedback)=self.feedback.lock(){*feedback=serde_json::json!({});}
        if let Ok(mut opening)=self.opening.lock(){*opening=None;}
    }
    fn current_tool(&self) -> String {
        self.tool
            .lock()
            .ok()
            .map(|t| if t.is_empty() { "pointer".into() } else { t.clone() })
            .unwrap_or_else(|| "pointer".into())
    }
}
#[derive(Clone, Deserialize, Serialize)]
pub struct Action {
    pub action: String,
    pub value: Option<String>,
}
fn context(app: &tauri::AppHandle, id: &str) -> Result<Context, String> {
    session::editor(app,id)
        .context
        .lock()
        .map_err(|_| "Editor ocupado")?
        .as_ref()
        .filter(|c| c.id == id)
        .cloned()
        .ok_or_else(|| "La captura ya termino".into())
}
pub(crate) fn active_overlay_window(app: &tauri::AppHandle, secondary: bool) -> Option<tauri::WebviewWindow> {
    let scope = if secondary { "image-session" } else { "screen" };
    let ctx = context_for(app, scope)?;
    app.get_webview_window(&ctx.source_label)
}

#[cfg(windows)]
fn set_tools_owner(tools: &tauri::WebviewWindow, owner: Option<&tauri::WebviewWindow>) {
    let owner_raw = owner.and_then(|w| w.hwnd().ok()).map(|h| h.0 as isize).unwrap_or(0);
    let clone = tools.clone();
    let _ = tools.run_on_main_thread(move || {
        use windows::Win32::{
            Foundation::HWND,
            UI::WindowsAndMessaging::{SetWindowLongPtrW, GWLP_HWNDPARENT},
        };
        if let Ok(raw) = clone.hwnd() {
            unsafe {
                let _ = SetWindowLongPtrW(HWND(raw.0), GWLP_HWNDPARENT, owner_raw);
            }
        }
    });
}
#[cfg(not(windows))]
fn set_tools_owner(_tools: &tauri::WebviewWindow, _owner: Option<&tauri::WebviewWindow>) {}

pub(crate) fn detach_tools_owner(app: &tauri::AppHandle, secondary: bool) {
    let scope = if secondary { "image-session" } else { "screen" };
    if let Some(tools) = app.get_webview_window(&session::label(scope, "screen-tools")) {
        set_tools_owner(&tools, None);
    }
}

pub(crate) fn detach_tools_owner_for(app: &tauri::AppHandle, label: &str) {
    if let Some(tools_label) = owned_tools(label) {
        if let Some(tools) = app.get_webview_window(&tools_label) {
            set_tools_owner(&tools, None);
        }
    }
}

fn sync_global_undo(app: &tauri::AppHandle) {
    let mut can_undo = false;
    let mut can_redo = false;
    for scope in ["image-session", "screen"] {
        let editor = session::editor(app, scope);
        if editor.configured.load(Ordering::SeqCst)
            && editor.context.lock().ok().is_some_and(|c| c.is_some())
        {
            can_undo |= editor.can_undo.load(Ordering::SeqCst);
            can_redo |= editor.can_redo.load(Ordering::SeqCst);
        }
    }
    crate::windows_capture_keys::sync_editor_undo(app, can_undo, can_redo);
}

/// Dispatches a global Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y intercepted by the low-level
/// keyboard hook to whichever live capture session currently owns annotation history.
pub fn dispatch_global_undo(app: &tauri::AppHandle, redo: bool) {
    for scope in ["image-session", "screen"] {
        let editor = session::editor(app, scope);
        if !editor.configured.load(Ordering::SeqCst) {
            continue;
        }
        let ready = if redo {
            editor.can_redo.load(Ordering::SeqCst)
        } else {
            editor.can_undo.load(Ordering::SeqCst)
        };
        if !ready {
            continue;
        }
        if let Some(ctx) = editor.context.lock().ok().and_then(|c| c.clone()) {
            let _ = screen_editor_action(
                app.clone(),
                ctx.id,
                Action {
                    action: if redo { "redo" } else { "undo" }.into(),
                    value: None,
                },
            );
            return;
        }
    }
}

pub(crate) fn sync_overlay_input(app: &tauri::AppHandle, ctx: &Context) -> Result<(), String> {
    let Some(overlay) = app.get_webview_window(&ctx.source_label) else {
        return Ok(());
    };
    let editor = session::editor(app, &ctx.id);
    if ctx.kind == "video" && ctx.embedded_ink {
        if editor.dragging.load(Ordering::SeqCst) {
            return Ok(());
        }
        let tool = editor.current_tool();
        let has_marks = editor.has_marks.load(Ordering::SeqCst);
        if tool != "pointer" || has_marks {
            screen::unprotect(&overlay)?;
        } else {
            screen::protect(&overlay)?;
        }
        let mode = if tool != "pointer" {
            screen::VideoOverlayInput::Solid(ctx.rect)
        } else if has_marks {
            screen::VideoOverlayInput::Passthrough
        } else {
            screen::VideoOverlayInput::Ring(ctx.rect, (ctx.monitor_width, ctx.monitor_height))
        };
        screen::configure_video_overlay_input(&overlay, mode)?;
    } else {
        screen::protect(&overlay)?;
        screen::set_frame_region(&overlay, None)?;
        crate::floating_window::click_through(&overlay, false)
            .map_err(|e| e.to_string())?;
        overlay.set_focusable(true).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn hide_session(app: &tauri::AppHandle, secondary:bool) {
    let scope=if secondary {"image-session"}else{"screen"};
    let editor=session::editor(app,scope);
    let overlay_label = editor.context.lock().ok().and_then(|c| c.as_ref().map(|v| v.source_label.clone()));
    detach_tools_owner(app, secondary);
    editor.clear();
    sync_global_undo(app);
    if let Some(w)=app.get_webview_window(&session::label(scope,"screen-tools")) {
        let _=crate::floating_window::click_through(&w, true);
        let _=crate::floating_window::set_pixel_rects(&w, None, 0);
        let _=w.hide();
        let _=session::emit_window(&w,"screen-editor-reset",Option::<Context>::None);
    }
    if let Some(label) = overlay_label {
        if let Some(w) = app.get_webview_window(&label) {
            let _ = screen::protect(&w);
            let _ = screen::set_frame_region(&w, None);
            let _ = crate::floating_window::click_through(&w, true);
            let _ = w.hide();
            let _ = session::emit_window(&w, "screen-editor-reset", Option::<Context>::None);
        }
    }
}
/// Destroys the hidden capture tools window (`screen-tools`) once captures have
/// been idle for `lifecycle::editor_release_after` (45 s in Light mode or low RAM, 120 s
/// otherwise). `warm` rebuilds it while the next selection is on screen.
pub fn destroy_session(app: &tauri::AppHandle, secondary: bool) {
    let scope = if secondary { "image-session" } else { "screen" };
    detach_tools_owner(app, secondary);
    if let Some(w) = app.get_webview_window(&session::label(scope, "screen-tools")) {
        if !w.is_visible().unwrap_or(true) {
            crate::lifecycle::retire(&w);
        }
    }
}
/// First idle stage of the main editor: hidden, renderer suspended, memory target LOW,
/// so a capture shortly after the previous one still opens instantly.
pub fn suspend_session(app: &tauri::AppHandle, secondary: bool) {
    let scope = if secondary { "image-session" } else { "screen" };
    if let Some(w) = app.get_webview_window(&session::label(scope, "screen-tools")) {
        if !w.is_visible().unwrap_or(true) {
            suspend_window(&w);
        }
    }
}
/// Label of the tools window that may be owned by a selector overlay window,
/// so ownership is detached before retiring the selector.
pub(crate) fn owned_tools(selector_label: &str) -> Option<String> {
    if selector_label.starts_with("screen-select-") {
        Some("screen-tools".into())
    } else if selector_label.starts_with("image-select-") {
        Some("image-tools".into())
    } else {
        None
    }
}
/// Hidden editor WebView: tell Chromium it is not shown, lower its memory target and
/// suspend its renderer. `wake_window` undoes it before the next use.
fn suspend_window(window: &tauri::WebviewWindow) {
    #[cfg(windows)]
    let _ = window.with_webview(|webview| unsafe {
        let _ = webview.controller().SetIsVisible(false);
    });
    crate::set_webview_memory_low(window, true, true);
}
fn wake_window(window: &tauri::WebviewWindow) {
    crate::set_webview_visible(window, true);
}
pub fn context_for(app:&tauri::AppHandle,scope:&str)->Option<Context> {
    session::editor(app,scope).context.lock().unwrap_or_else(|e|e.into_inner()).clone()
}
pub(crate) fn region_for(app:&tauri::AppHandle,scope:&str)->Option<Region> {
    *session::editor(app,scope).region.lock().unwrap_or_else(|e|e.into_inner())
}
fn tools_window(app: &tauri::AppHandle, label: &str) -> Result<tauri::WebviewWindow, String> {
    // An editor being destroyed for idleness is waited out and rebuilt, never reused.
    if let Some(w) = crate::lifecycle::usable(app, label) {
        return Ok(w);
    }
    let window = tauri::WebviewWindowBuilder::new(
        app,
        label,
        tauri::WebviewUrl::App("overlay.html?view=screen-tools".into()),
    )
    .title("Whispera · Herramientas de captura")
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
    screen::mark_capture_tool_window(&window);
    crate::memory_guard::watch_renderer(&window);
    Ok(window)
}
fn prepare_tools(app: &tauri::AppHandle, scope: &str) -> Result<tauri::WebviewWindow, String> {
    let editor = session::editor(app, scope);
    let _gate = editor.windows.lock().map_err(|_| "Herramientas ocupadas")?;
    let tools = tools_window(app, &session::label(scope, "screen-tools"))?;
    wake_window(&tools);
    if session::selector(scope) {
        if let Ok(overlay) = screen::ensure_overlay_window(app, scope) {
            wake_window(&overlay);
        }
    }
    Ok(tools)
}
/// Creates the tools window now (or waits for a running warm-up) without
/// configuring it, so a caller can do it outside the capture gate.
pub(crate) fn prepare(app: &tauri::AppHandle, scope: &str) -> Result<(), String> {
    prepare_tools(app, scope).map(|_| ())
}
// Start only once the selector is visible. No extra sessions are created at
// startup, and a fast selection shares this creation gate instead of racing it.
pub(crate) fn warm(app: &tauri::AppHandle, scope: &str) {
    if session::editor(app,scope).warming.swap(true,Ordering::SeqCst) {return;}
    let app=app.clone();let scope=scope.to_string();
    tauri::async_runtime::spawn_blocking(move||{
        if let Err(error)=prepare_tools(&app,&scope) {
            let _=app.state::<crate::storage::Store>().event(&format!("Preparacion de herramientas: {error}"));
        }
        session::editor(&app,&scope).warming.store(false,Ordering::SeqCst);
    });
}
pub(crate) fn raise_controls(app: &tauri::AppHandle) {
    let mut candidates = Vec::new();
    #[cfg(windows)]
    let mut native_anchors: Vec<(bool, tauri::WebviewWindow)> = Vec::new();
    let image_freeze_visible = app
        .webview_windows()
        .iter()
        .any(|(label, window)| label.starts_with("image-freeze-") && window.is_visible().unwrap_or(false))
        || screen::native_backdrop_active(true);
    for scope in ["screen", "image-session"] {
        let secondary = session::secondary(scope);
        // Keep the ongoing video's input surfaces below the still-image freeze.
        if !secondary && image_freeze_visible {
            continue;
        }
        // The unified overlay (`screen-select-*` / `image-select-*`) sits above the
        // native backdrop and below `screen-tools`. Check `is_visible()` on the main
        // thread so queued `window.show()` calls have already executed before ordering.
        for (label, source) in app.webview_windows() {
            if label.starts_with(if secondary { "image-select-" } else { "screen-select-" }) {
                #[cfg(windows)]
                if screen::native_backdrop_active(secondary) {
                    native_anchors.push((secondary, source.clone()));
                }
                candidates.push(source);
            }
        }
        if let Some(window) = app.get_webview_window(&session::label(scope, "screen-tools")) {
            candidates.push(window);
        }
    }
    let app_copy = app.clone();
    let _ = app.run_on_main_thread(move || {
        for window in candidates {
            if !window.is_visible().unwrap_or(false) {
                continue;
            }
            // Tao skips set_always_on_top(true) when the flag is already true.
            // Reorder the actual HWND so the overlay cannot cover the toolbar.
            let result = raise_window(&window);
            if let Err(error) = result {
                let _ = app_copy
                    .state::<crate::storage::Store>()
                    .event(&format!("No se pudieron ordenar las ventanas de captura: {error}"));
            }
        }
        #[cfg(windows)]
        for (secondary, overlay) in native_anchors {
            if !overlay.is_visible().unwrap_or(false) {
                continue;
            }
            if let Ok(hwnd) = overlay.hwnd() {
                screen::lower_native_backdrop(secondary, windows::Win32::Foundation::HWND(hwnd.0));
            }
        }
    });
}
#[cfg(windows)]
const FROZEN_ORDER_GUARD: usize = 0x5746525a;
#[cfg(windows)]
unsafe extern "system" fn frozen_order_guard(hwnd:windows::Win32::Foundation::HWND,message:u32,wp:windows::Win32::Foundation::WPARAM,lp:windows::Win32::Foundation::LPARAM,id:usize,_data:usize)->windows::Win32::Foundation::LRESULT {
    use windows::Win32::{Foundation::LRESULT,UI::{Shell::{DefSubclassProc,RemoveWindowSubclass},WindowsAndMessaging::{WM_MOUSEACTIVATE,MA_NOACTIVATEANDEAT,WM_WINDOWPOSCHANGING,WINDOWPOS,SWP_NOZORDER,WM_NCDESTROY}}};
    if message==WM_MOUSEACTIVATE {return LRESULT(MA_NOACTIVATEANDEAT as isize);}
    if message==WM_WINDOWPOSCHANGING&&lp.0!=0 {(*(lp.0 as *mut WINDOWPOS)).flags|=SWP_NOZORDER;}
    if message==WM_NCDESTROY {let _=RemoveWindowSubclass(hwnd,Some(frozen_order_guard),id);}
    DefSubclassProc(hwnd,message,wp,lp)
}
#[cfg(windows)]
fn freeze_native_order(hwnd:windows::Win32::Foundation::HWND,locked:bool)->Result<(),String> {
    use windows::Win32::UI::Shell::{SetWindowSubclass,RemoveWindowSubclass};
    unsafe {
        if locked&&!SetWindowSubclass(hwnd,Some(frozen_order_guard),FROZEN_ORDER_GUARD,0).as_bool(){return Err("No se pudo proteger el fondo de captura".into());}
        if !locked {let _=RemoveWindowSubclass(hwnd,Some(frozen_order_guard),FROZEN_ORDER_GUARD);}
    }Ok(())
}
#[cfg(windows)]
pub(crate) fn freeze_order(window:&tauri::WebviewWindow,locked:bool)->Result<(),String> {
    let child=window.clone();let (send,receive)=std::sync::mpsc::channel();
    window.run_on_main_thread(move||{
        let result=child.hwnd().map_err(|e|e.to_string()).and_then(|h|{
            let hwnd=windows::Win32::Foundation::HWND(h.0);
            if locked {raise_native(hwnd)?;}
            freeze_native_order(hwnd,locked)
        });let _=send.send(result);
    }).map_err(|e|e.to_string())?;
    receive.recv_timeout(std::time::Duration::from_secs(5)).map_err(|_|"No respondió el fondo de captura".to_string())?
}
pub(crate) fn raise_window(window: &tauri::WebviewWindow) -> Result<(), String> {
    #[cfg(windows)]
    { window.hwnd().map_err(|e| e.to_string()).and_then(|hwnd| raise_native(windows::Win32::Foundation::HWND(hwnd.0))) }
    #[cfg(not(windows))]
    { crate::screen_capture::native::window_action(window, 1, None) }
}
#[cfg(windows)]
pub(crate) fn raise_native(hwnd:windows::Win32::Foundation::HWND)->Result<(),String> {
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos,HWND_TOPMOST,SWP_NOMOVE,SWP_NOSIZE,SWP_NOACTIVATE,SWP_NOOWNERZORDER};
    unsafe {SetWindowPos(hwnd,Some(HWND_TOPMOST),0,0,0,0,SWP_NOMOVE|SWP_NOSIZE|SWP_NOACTIVATE|SWP_NOOWNERZORDER).map_err(|e|e.to_string())}
}
fn pixels(value: f64, scale: f64) -> u32 {
    (value * scale).round().max(1.) as u32
}
fn fit_start(value: i32, origin: i32, span: u32, size: u32, gap: i32) -> i32 {
    value.clamp(
        origin + gap,
        (origin + span as i32 - size as i32 - gap).max(origin + gap),
    )
}
fn intersection(a: Region, b: Region) -> u64 {
    let w = (a.x + a.width as i32).min(b.x + b.width as i32) - a.x.max(b.x);
    let h = (a.y + a.height as i32).min(b.y + b.height as i32) - a.y.max(b.y);
    w.max(0) as u64 * h.max(0) as u64
}
fn external_dock(region: Region, monitor: Region, width: u32, height: u32, gap: i32, vertical: bool, avoid: Option<Region>) -> Region {
    let cx = region.x + (region.width as i32 - width as i32) / 2;
    let cy = region.y + (region.height as i32 - height as i32) / 2;
    let left = (region.x - width as i32 - gap, cy);
    let right = (region.x + region.width as i32 + gap, cy);
    let above = (cx, region.y - height as i32 - gap);
    let below = (cx, region.y + region.height as i32 + gap);
    let mut candidates = if vertical { vec![left, right, above, below] } else { vec![below, above, right, left] };
    if let Some(other) = avoid {
        candidates.push((other.x + other.width as i32 + gap, cy));
        candidates.push((other.x - width as i32 - gap, cy));
        candidates.push((cx, other.y - height as i32 - gap));
        candidates.push((cx, other.y + other.height as i32 + gap));
        for x in [right.0, left.0] {
            candidates.push((x, other.y - height as i32 - gap));
            candidates.push((x, other.y + other.height as i32 + gap));
        }
    }
    let candidates: Vec<Region> = candidates.into_iter().map(|(x,y)| Region {
        x: fit_start(x, monitor.x, monitor.width, width, gap),
        y: fit_start(y, monitor.y, monitor.height, height, gap),
        width, height,
        ..monitor
    }).collect();
    // A narrow strip below a near-full-screen capture cannot hold a vertical
    // rail. Keep it at a side instead of minimizing overlap into the middle.
    if vertical && !candidates.iter().any(|dock| intersection(*dock, region)==0) {
        return candidates.into_iter().take(2).min_by_key(|dock| avoid.map_or(0, |other| intersection(*dock, other))).unwrap();
    }
    candidates.into_iter().min_by_key(|dock| (
        avoid.map_or(0, |other| intersection(*dock, other)),
        intersection(*dock, region),
    )).unwrap()
}
fn tool_bounds(region: Region, monitor: Region, scale: f64, compact: bool) -> Region {
    let gap = pixels(10., scale) as i32;
    let width = pixels(50., scale).min(monitor.width.saturating_sub(2 * gap as u32));
    let full_height = pixels(510., scale).min(monitor.height.saturating_sub(2 * gap as u32));
    let height = if compact { pixels(96., scale).min(full_height) } else { full_height };
    let mut dock = external_dock(region, monitor, width, height, gap, true, None);
    let hud_width = pixels(420., scale);
    let hud_height = pixels(56., scale);
    let left_room = dock.x - monitor.x - gap;
    let right_room = monitor.x + monitor.width as i32 - gap - dock.x - width as i32;
    if left_room < hud_width as i32 + gap && right_room < hud_width as i32 + gap
        && (full_height + hud_height + 3 * gap as u32 > monitor.height
            || (dock.y-monitor.y < hud_height as i32+2*gap
                && monitor.y+monitor.height as i32-dock.y-(full_height as i32) < hud_height as i32+2*gap))
        && width + hud_width + 3 * gap as u32 <= monitor.width
    {
        // Reserve horizontal space when Windows scaling leaves no vertical room.
        dock.x = if left_room <= right_room { monitor.x + gap }
            else { monitor.x + monitor.width as i32 - width as i32 - gap };
    }
    dock
}
fn hud_anchor(region: Region, monitor: Region, scale: f64, _hud_scale: f64) -> (Region, bool) {
    let gap = pixels(10., scale) as i32;
    let mut width = pixels(420., scale)
        .min(monitor.width.saturating_sub(2 * gap as u32));
    let height = pixels(56., scale);
    let tools=tool_bounds(region,monitor,scale,false);
    if tools.height+height+3*gap as u32>monitor.height {
        let free_left=(tools.x-monitor.x-2*gap).max(1) as u32;
        let free_right=(monitor.x+monitor.width as i32-tools.x-tools.width as i32-2*gap).max(1) as u32;
        width=width.min(free_left.max(free_right));
    }
    let anchor = external_dock(region, monitor, width, height, gap, false,
        Some(tools));
    (anchor, false)
}
fn fit_hud_scale(region: Region, monitor: Region, scale: f64, preferred: f64) -> f64 {
    let initial = preferred.min(0.85);
    let (anchor, _) = hud_anchor(region, monitor, scale, initial);
    let gap = pixels(10., scale) as i32;
    let below = monitor.y + monitor.height as i32 - gap - anchor.y;
    let above = anchor.y + anchor.height as i32 - monitor.y - gap;
    initial.min(((above.max(below) as f64 / scale - 64.) / 450.).max(0.15))
}
fn dock_bounds(
    ctx: &Context,
    region: Region,
    monitor: Region,
    label: &str,
    compact: bool,
) -> Result<Region, String> {
    if label.ends_with("-tools") {
        return Ok(tool_bounds(region, monitor, ctx.scale, compact));
    }
    if !label.ends_with("-hud") {
        return Err("Vista incorrecta".into());
    }
    let (dock, _) = hud_anchor(region, monitor, ctx.scale, ctx.hud_scale);
    Ok(dock)
}
fn place_controls(
    window: &tauri::WebviewWindow,
    ctx: &Context,
    region: Region,
    monitor: Region,
    compact: bool,
) -> Result<(), String> {
    let dock = configured_dock(window.app_handle(),ctx,region,monitor,window.label(),compact)?;
    screen::place_window(window, dock)
}
fn measured_tool_bounds(region:Region,monitor:Region,scale:f64,dock:&crate::capture_docks::Dock,compact:bool)->Region {
    let mut automatic=tool_bounds(region,monitor,scale,dock.compact||compact);
    if dock.size.is_none() {
        let w = pixels(if dock.compact || compact { 210. } else { 468. }, scale);
        let h = pixels(if dock.compact || compact { 44. } else { 86. }, scale);
        automatic.width = w.min(monitor.width.saturating_sub(16).max(1));
        automatic.height = h.min(monitor.height.saturating_sub(16).max(1));
    }
    let mut result=crate::capture_docks::placed(automatic,monitor,dock,scale);
    if dock.anchor.is_none(){
        result=external_dock(region,monitor,result.width,result.height,pixels(10.,scale) as i32,false,None);
        if intersection(region,monitor)==monitor.width as u64*monitor.height as u64 {result.y=monitor.y+monitor.height as i32-result.height as i32-pixels(16.,scale) as i32;}
    }
    result
}
fn configured_dock(app:&tauri::AppHandle,ctx:&Context,region:Region,monitor:Region,label:&str,compact:bool)->Result<Region,String> {
    let editor=session::editor(app,&ctx.id);
    let docks=editor.docks.lock().map_err(|_|"Controles ocupados")?;
    configured_dock_from(ctx,region,monitor,label,compact,&docks)
}
fn configured_dock_from(ctx:&Context,region:Region,monitor:Region,label:&str,compact:bool,docks:&crate::capture_docks::Docks)->Result<Region,String> {
    if label.ends_with("-tools"){return Ok(measured_tool_bounds(region,monitor,ctx.scale,&docks.tools,compact));}
    let automatic=dock_bounds(ctx,region,monitor,label,false)?;
    let dock=&docks.hud;
    let mut result=crate::capture_docks::placed(automatic,monitor,dock,ctx.scale);
    if dock.anchor.is_none(){
        if automatic.width<pixels(420.,ctx.scale)&&dock.size.is_none(){result.width=result.width.min(automatic.width);}
        let tools=measured_tool_bounds(region,monitor,ctx.scale,&docks.tools,false);
        result=external_dock(region,monitor,result.width,result.height,pixels(10.,ctx.scale) as i32,false,Some(tools));
    }
    Ok(result)
}
fn dependent_hud_update(ctx:&Context,region:Region,monitor:Region,before:&crate::capture_docks::Docks,after:&crate::capture_docks::Docks)->Result<Option<Region>,String> {
    // Toolbar measurement/rotation can change the free space without changing
    // the selection. Keep the automatic HUD in sync, never override a user drag.
    if after.hud.anchor.is_some() || after.hud.drag_origin.is_some() {return Ok(None);}
    let old=configured_dock_from(ctx,region,monitor,"screen-hud",false,before)?;
    let next=configured_dock_from(ctx,region,monitor,"screen-hud",false,after)?;
    Ok((next!=old).then_some(next))
}
pub(crate) fn drag_controls(app:&tauri::AppHandle,source:&tauri::WebviewWindow,active:bool)->Result<(),String> {
    let ctx=context_for(app,source.label()).ok_or("Captura no disponible")?;
    let editor=session::editor(app,source.label());
    // Ending a drag always clears the flag; starting one only marks it once the
    // editor is valid, so a failed start cannot leave it stuck.
    if !active {editor.dragging.store(false,Ordering::SeqCst);}
    let region=editor.region.lock().map_err(|_|"Editor ocupado")?.ok_or("Captura no disponible")?;
    let monitor=editor.monitor.lock().map_err(|_|"Editor ocupado")?.ok_or("Monitor no disponible")?;
    if active {editor.dragging.store(true,Ordering::SeqCst);}
    if active {
        if let Some(tools)=app.get_webview_window(&session::label(source.label(),"screen-tools")) {
            session::emit_window(&tools,"screen-editor-drag",&ctx.id).map_err(|e|e.to_string())?;
            place_controls(&tools,&ctx,region,monitor,editor.compact.load(Ordering::SeqCst))?;
        }
    }
    // Restore the committed docks on cancellation/failure, or finish at the new region.
    if !active { preview_controls(app,source,region)?; }
    Ok(())
}
pub(crate) fn preview_controls(app:&tauri::AppHandle,source:&tauri::WebviewWindow,region:Region)->Result<(),String> {
    let ctx=context_for(app,source.label()).ok_or("Captura no disponible")?;
    let editor=session::editor(app,source.label());
    let monitor=editor.monitor.lock().map_err(|_|"Editor ocupado")?.ok_or("Monitor no disponible")?;
    let mut positions=Vec::new();
    if let Some(window)=app.get_webview_window(&session::label(source.label(),"screen-tools")) {
        let dock=configured_dock(app,&ctx,region,monitor,window.label(),editor.compact.load(Ordering::SeqCst))?;
        positions.push((window,dock));
    }
    let app_copy=app.clone();let scope=source.label().to_string();let id=ctx.id;
    app.run_on_main_thread(move||{
        if context_for(&app_copy,&scope).is_none_or(|c|c.id!=id){return;}
        #[cfg(windows)]
        let native=positions.iter().map(|(window,dock)|window.hwnd().map(|h|(windows::Win32::Foundation::HWND(h.0),dock.x,dock.y))).collect::<Result<Vec<_>,_>>();
        #[cfg(windows)]
        let result=native.map_err(|e|e.to_string()).and_then(|windows|move_native_controls(&windows));
        #[cfg(not(windows))]
        let result=positions.iter().try_for_each(|(window,dock)|crate::screen_capture::native::place(window,*dock,false));
        if let Err(error)=result {let _=app_copy.state::<crate::storage::Store>().event(&format!("No se pudieron mover las herramientas de captura: {error}"));}
    }).map_err(|e|e.to_string())
}
#[cfg(windows)]
fn move_native_controls(windows:&[(windows::Win32::Foundation::HWND,i32,i32)])->Result<(),String> {
    use windows::Win32::UI::WindowsAndMessaging::{BeginDeferWindowPos,DeferWindowPos,EndDeferWindowPos,SWP_NOSIZE,SWP_NOZORDER,SWP_NOACTIVATE,SWP_NOOWNERZORDER};
    if windows.is_empty(){return Ok(());}
    unsafe {
        let mut batch=BeginDeferWindowPos(windows.len() as i32).map_err(|e|e.to_string())?;
        for (window,x,y) in windows {
            batch=DeferWindowPos(batch,*window,None,*x,*y,0,0,SWP_NOSIZE|SWP_NOZORDER|SWP_NOACTIVATE|SWP_NOOWNERZORDER).map_err(|e|e.to_string())?;
        }
        EndDeferWindowPos(batch).map_err(|e|e.to_string())
    }
}
#[cfg(not(windows))]
fn screenshot(_app: &tauri::AppHandle, region: Region, exclude_ink: bool) -> Result<Vec<u8>, String> {
    crate::screen_capture::png_with_ink(region, !exclude_ink)
}
#[cfg(windows)]
fn screenshot(app: &tauri::AppHandle, region: Region, exclude_ink: bool) -> Result<Vec<u8>, String> {
    // A hidden or visible primary overlay window may still be in DWM's close animation.
    // Exclude it only while sampling, then restore its affinity for video annotations.
    let _ink_exclusion=if exclude_ink {active_overlay_window(app, false)} else {None}.map(|window| {
        let hwnd=windows::Win32::Foundation::HWND(window.hwnd().map_err(|e|e.to_string())?.0);
        crate::screen_capture::InkExclusion::new(hwnd)
    }).transpose()?;
    match crate::screen_capture::png(region) {
        Ok(bytes) => return Ok(bytes),
        Err(error) => { let _=app.state::<crate::storage::Store>().event(&format!("Captura nativa no disponible; usando respaldo FFmpeg: {error}")); }
    }
    screenshot_ffmpeg(app,region)
}
#[cfg(windows)]
fn screenshot_ffmpeg(app: &tauri::AppHandle, region: Region) -> Result<Vec<u8>, String> {
    let root = app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("screenshots");
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let path = root.join(format!("{}.png", uuid::Uuid::new_v4()));
    let mut child = screen::command(&screen::ffmpeg(app)?)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "gdigrab",
            "-draw_mouse",
            "0",
            "-offset_x",
            &region.x.to_string(),
            "-offset_y",
            &region.y.to_string(),
            "-video_size",
            &format!("{}x{}", region.width, region.height),
            "-i",
            "desktop",
            "-frames:v",
            "1",
            "-update",
            "1",
        ])
        .arg(&path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        if let Some(exit) = child.try_wait().map_err(|e| e.to_string())? {
            if !exit.success() {
                let _ = fs::remove_file(&path);
                return Err("No se pudo capturar la imagen".into());
            }
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(&path);
            return Err("La captura de imagen no respondio".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let bytes = fs::read(&path).map_err(|e| e.to_string());
    let _ = fs::remove_file(&path);
    bytes
}
pub fn open(
    app: &tauri::AppHandle,
    source: &tauri::WebviewWindow,
    rect: Rect,
    region: Region,
    kind: &str,
) -> Result<(), String> {
    open_with_image(app, source, rect, region, kind, None)
}
/// Saves only the 4 corner squares touched by `round_rgba` (~12 KB at 2x DPI)
/// so auto-copy can avoid cloning an entire multi-megabyte image buffer.
fn backup_corners(image: &image::RgbaImage, scale: f64) -> Vec<(u32, u32, [u8; 4])> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 || !scale.is_finite() || scale <= 0. {
        return Vec::new();
    }
    let radius = (14. * scale).min(width as f64 / 2.).min(height as f64 / 2.);
    let extent = radius.ceil() as u32;
    let mut saved = Vec::with_capacity((extent as usize * extent as usize).saturating_mul(4));
    for y in 0..extent {
        for x in 0..extent {
            let corners = [
                (x, y),
                (width - 1 - x, y),
                (x, height - 1 - y),
                (width - 1 - x, height - 1 - y),
            ];
            for (index, &(px, py)) in corners.iter().enumerate() {
                if corners[..index].contains(&(px, py)) {
                    continue;
                }
                saved.push((px, py, image.get_pixel(px, py).0));
            }
        }
    }
    saved
}
fn restore_corners(image: &mut image::RgbaImage, saved: &[(u32, u32, [u8; 4])]) {
    for &(px, py, rgba) in saved {
        *image.get_pixel_mut(px, py) = image::Rgba(rgba);
    }
}
fn copy_rgba_now(
    app: &tauri::AppHandle,
    scale: f64,
    original: image::RgbaImage,
) -> Result<Result<(), (String, image::RgbaImage)>, String> {
    let corners = backup_corners(&original, scale);
    let mut rounded = crate::screen_capture::round_rgba(original, scale)?;
    // The clipboard is what the user waits for: hand it the pixels directly (no PNG
    // round trip), release the frozen desktop, and save the history copy afterwards.
    let copy = (|| -> Result<(), String> {
        let (width, height) = rounded.dimensions();
        let image = tauri::image::Image::new(rounded.as_raw(), width, height);
        app.clipboard().write_image(&image).map_err(|e| e.to_string())
    })();
    match copy {
        Ok(()) => {
            let app = app.clone();
            std::thread::spawn(move || {
                let saved = (|| -> Result<(), String> {
                    let bytes = crate::screen_capture::rgba_png(&rounded)?;
                    let root = app.path().app_cache_dir().map_err(|e| e.to_string())?.join("screenshots");
                    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
                    let path = root.join(format!("{}.png", uuid::Uuid::new_v4()));
                    fs::write(&path, &bytes).map_err(|e| e.to_string())?;
                    crate::capture_history::remember(&app.state::<crate::storage::Store>(), "image", &path)
                })();
                if let Err(error) = saved {
                    let _ = app.state::<crate::storage::Store>().event(&format!("Captura copiada, pero no se guardo en el historial: {error}"));
                }
            });
            Ok(Ok(()))
        }
        Err(error) => {
            restore_corners(&mut rounded, &corners);
            Ok(Err((error, rounded)))
        }
    }
}
pub fn copy_immediately_rgba(
    app: &tauri::AppHandle,
    source: &tauri::WebviewWindow,
    rect: Rect,
    region: Region,
    original: image::RgbaImage,
) -> Result<bool, String> {
    let scale = source.scale_factor().map_err(|e| e.to_string())?;
    if let Err((error, restored)) = copy_rgba_now(app, scale, original)? {
        open_with_rgba(app, source, rect, region, restored)?;
        *session::editor(app,source.label())
            .feedback
            .lock()
            .map_err(|_| "Editor ocupado")? = serde_json::json!({"error": format!("No se pudo copiar automaticamente: {error}. La imagen sigue abierta para reintentar.")});
        return Ok(false);
    }
    Ok(true)
}
#[cfg(windows)]
pub(crate) fn copy_immediately_native_rgba(
    app: &tauri::AppHandle,
    source_label: &str,
    monitor: Region,
    scale: f64,
    rect: Rect,
    region: Region,
    original: image::RgbaImage,
) -> Result<bool, String> {
    if let Err((error, restored)) = copy_rgba_now(app, scale, original)? {
        open_native_rgba(app, source_label, monitor, scale, rect, region, restored)?;
        *session::editor(app, source_label)
            .feedback
            .lock()
            .map_err(|_| "Editor ocupado")? = serde_json::json!({"error": format!("No se pudo copiar automaticamente: {error}. La imagen sigue abierta para reintentar.")});
        return Ok(false);
    }
    Ok(true)
}
pub(crate) fn open_with_rgba(
    app: &tauri::AppHandle,
    source: &tauri::WebviewWindow,
    rect: Rect,
    region: Region,
    raw: image::RgbaImage,
) -> Result<(), String> {
    let scale = source.scale_factor().map_err(|e| e.to_string())?;
    let position = source.inner_position().map_err(|e| e.to_string())?;
    let size = source.inner_size().map_err(|e| e.to_string())?;
    let monitor = Region {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
        ..region
    };
    open_session(app, source.label(), Some(source), monitor, scale, rect, region, "image", Some(Vec::new()), Some(raw))
}
#[cfg(windows)]
pub(crate) fn open_native_rgba(
    app: &tauri::AppHandle,
    source_label: &str,
    monitor: Region,
    scale: f64,
    rect: Rect,
    region: Region,
    raw: image::RgbaImage,
) -> Result<(), String> {
    open_session(app, source_label, None, monitor, scale, rect, region, "image", Some(Vec::new()), Some(raw))
}
/// Video area chosen in the native selector: `source` is the (possibly just created)
/// frame window; the monitor and scale come from the selection, not from the window.
#[cfg(windows)]
pub(crate) fn open_video_native(
    app: &tauri::AppHandle,
    source: &tauri::WebviewWindow,
    monitor: Region,
    scale: f64,
    rect: Rect,
    region: Region,
) -> Result<(), String> {
    open_session(app, source.label(), Some(source), monitor, scale, rect, region, "video", None, None)
}
pub(crate) fn open_with_image(
    app: &tauri::AppHandle,
    source: &tauri::WebviewWindow,
    rect: Rect,
    region: Region,
    kind: &str,
    image: Option<Vec<u8>>,
) -> Result<(), String> {
    let scale = source.scale_factor().map_err(|e| e.to_string())?;
    let position = source.inner_position().map_err(|e| e.to_string())?;
    let size = source.inner_size().map_err(|e| e.to_string())?;
    let monitor = Region {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
        ..region
    };
    open_session(app, source.label(), Some(source), monitor, scale, rect, region, kind, image, None)
}
fn open_session(
    app: &tauri::AppHandle,
    source_label: &str,
    source: Option<&tauri::WebviewWindow>,
    monitor: Region,
    scale: f64,
    rect: Rect,
    region: Region,
    kind: &str,
    image: Option<Vec<u8>>,
    raw_image: Option<image::RgbaImage>,
) -> Result<(), String> {
    hide_session(app,session::secondary(source_label));
    let opening=Instant::now();
    let bytes = match image {
        Some(bytes) => bytes,
        None if kind == "image" => screenshot(app, region, true)?,
        _ => Vec::new(),
    };
    let hud_scale = fit_hud_scale(
        region,
        monitor,
        scale,
        app.state::<crate::storage::Store>()
            .get::<crate::storage::Settings>("settings")?
            .recorder_scale,
    );
    let hud_above = hud_anchor(region, monitor, scale, hud_scale).1;
    let ctx = Context {
        id: format!("{}{}",if session::secondary(source_label) {"image-"}else{""},uuid::Uuid::new_v4()),
        kind: kind.into(),
        width: rect.width,
        height: rect.height,
        scale,
        hud_scale,
        hud_above,
        rect,
        monitor_width: monitor.width as f64 / scale,
        monitor_height: monitor.height as f64 / scale,
        source_label: source_label.into(),
        embedded_ink: source.is_some(),
        frame_color: app
            .state::<crate::storage::Store>()
            .get::<screen::Preferences>("screen_preferences")
            .unwrap_or_default()
            .frame_color,
    };
    let editor = session::editor(app,source_label);
    let mut docks=app.state::<crate::storage::Store>().get::<crate::capture_docks::Docks>("capture_dock_preferences").unwrap_or_default();
    docks.sanitize();
    editor.compact.store(docks.tools.compact,Ordering::SeqCst);
    editor.has_marks.store(false, Ordering::SeqCst);
    editor.can_undo.store(false, Ordering::SeqCst);
    editor.can_redo.store(false, Ordering::SeqCst);
    if let Ok(mut tool) = editor.tool.lock() { *tool = "pointer".into(); }
    *editor.docks.lock().map_err(|_|"Controles ocupados")?=docks;
    *editor.opening.lock().map_err(|_|"Editor ocupado")?=Some((opening,Default::default()));
    *editor.region.lock().map_err(|_| "Editor ocupado")? = Some(region);
    *editor.monitor.lock().map_err(|_| "Editor ocupado")? = Some(monitor);
    *editor.image.lock().map_err(|_| "Editor ocupado")? = bytes;
    *editor.raw_image.lock().map_err(|_| "Editor ocupado")? = raw_image;
    *editor.context.lock().map_err(|_| "Editor ocupado")? = Some(ctx.clone());
    *editor.feedback.lock().map_err(|_| "Editor ocupado")? = serde_json::json!({});
    let overlay = match source {
        Some(window) => window.clone(),
        None => screen::ensure_overlay_window(app, source_label)?,
    };
    let tools = prepare_tools(app, source_label)?;
    wake_window(&overlay);
    if !ctx.embedded_ink {
        // Windows native image capture: the native selector owns the frozen backdrop
        // and resize handles; the unified WebView sits directly over `region`.
        screen::protect(&overlay)?;
        screen::set_frame_region(&overlay, None)?;
        screen::place_window(&overlay, region)?;
        crate::floating_window::click_through(&overlay, false).map_err(|e| e.to_string())?;
        overlay.set_focusable(true).map_err(|e| e.to_string())?;
        screen::update_native_backdrop(session::secondary(source_label), region);
    } else {
        if kind == "image" {
            screen::frozen_dim(&overlay, Some(rect), false);
        }
        sync_overlay_input(app, &ctx)?;
    }
    screen::protect(&tools)?;
    let _ = crate::floating_window::set_pixel_rects(&tools, None, 0);
    crate::floating_window::click_through(&tools, false).map_err(|e| e.to_string())?;
    set_tools_owner(&tools, Some(&overlay));
    place_controls(&tools, &ctx, region, monitor, false)?;
    editor.configured.store(true, Ordering::SeqCst);
    for w in [&overlay, &tools] {
        session::emit_window(w, "screen-editor-reset", &ctx)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
pub(crate) fn resize(app:&tauri::AppHandle,source:&tauri::WebviewWindow,id:&str,rect:Rect,region:Region,bytes:Option<Vec<u8>>) -> Result<(),String> {
    let mut ctx=context(app,id)?;let editor=session::editor(app,source.label());
    let monitor=editor.monitor.lock().map_err(|_|"Editor ocupado")?.ok_or("Pantalla no disponible")?;
    ctx.rect=rect;ctx.width=rect.width;ctx.height=rect.height;
    ctx.hud_scale=fit_hud_scale(region,monitor,ctx.scale,app.state::<crate::storage::Store>().get::<crate::storage::Settings>("settings")?.recorder_scale);
    ctx.hud_above=hud_anchor(region,monitor,ctx.scale,ctx.hud_scale).1;
    if let Some(bytes)=bytes{*editor.image.lock().map_err(|_|"Editor ocupado")?=bytes;}
    *editor.region.lock().map_err(|_|"Editor ocupado")?=Some(region);
    *editor.context.lock().map_err(|_|"Editor ocupado")?=Some(ctx.clone());
    screen::update_native_backdrop(session::secondary(source.label()), region);
    if !ctx.embedded_ink {
        screen::place_window(source, region)?;
    } else if ctx.kind == "video" {
        sync_overlay_input(app, &ctx)?;
    }
    if let Some(window)=app.get_webview_window(&session::label(source.label(),"screen-tools")){place_controls(&window,&ctx,region,monitor,editor.compact.load(Ordering::SeqCst))?;}
    for window in [Some(source.clone()),app.get_webview_window(&session::label(source.label(),"screen-tools"))].into_iter().flatten(){
        session::emit_window(&window,"screen-editor-reset",&ctx).map_err(|e|e.to_string())?;
    }
    raise_controls(app);
    Ok(())
}
#[cfg(windows)]
pub(crate) fn native_resize_state(app: &tauri::AppHandle, source_label: &str, active: bool) {
    let editor = session::editor(app, source_label);
    if !editor.configured.load(Ordering::SeqCst) {
        return;
    }
    if let Some(overlay) = app.get_webview_window(source_label) {
        if active {
            let _ = overlay.hide();
        } else {
            let _ = overlay.show();
            raise_controls(app);
        }
    }
}
#[cfg(windows)]
pub(crate) fn resize_native_rgba(
    app: &tauri::AppHandle,
    source_label: &str,
    rect: Rect,
    region: Region,
    raw: image::RgbaImage,
) -> Result<(), String> {
    let editor = session::editor(app, source_label);
    let mut ctx = editor
        .context
        .lock()
        .map_err(|_| "Editor ocupado")?
        .clone()
        .ok_or("Captura no disponible")?;
    let monitor = editor
        .monitor
        .lock()
        .map_err(|_| "Editor ocupado")?
        .ok_or("Pantalla no disponible")?;
    ctx.rect = rect;
    ctx.width = rect.width;
    ctx.height = rect.height;
    ctx.hud_scale = fit_hud_scale(
        region,
        monitor,
        ctx.scale,
        app.state::<crate::storage::Store>()
            .get::<crate::storage::Settings>("settings")?
            .recorder_scale,
    );
    ctx.hud_above = hud_anchor(region, monitor, ctx.scale, ctx.hud_scale).1;
    *editor.image.lock().map_err(|_| "Editor ocupado")? = Vec::new();
    *editor.raw_image.lock().map_err(|_| "Editor ocupado")? = Some(raw);
    *editor.region.lock().map_err(|_| "Editor ocupado")? = Some(region);
    *editor.context.lock().map_err(|_| "Editor ocupado")? = Some(ctx.clone());
    // The native selector has already applied the released rectangle. Posting it
    // back here could overwrite the preview from a newer drag.
    let overlay = app
        .get_webview_window(source_label)
        .ok_or("Editor no disponible")?;
    screen::place_window(&overlay, region)?;
    let _ = overlay.show();
    if let Some(tools) = app.get_webview_window(&session::label(source_label, "screen-tools")) {
        place_controls(&tools, &ctx, region, monitor, editor.compact.load(Ordering::SeqCst))?;
        session::emit_window(&tools, "screen-editor-reset", &ctx).map_err(|e| e.to_string())?;
    }
    session::emit_window(&overlay, "screen-editor-reset", &ctx).map_err(|e| e.to_string())?;
    raise_controls(app);
    Ok(())
}
#[tauri::command]
pub fn screen_editor_context(app:tauri::AppHandle,window:tauri::WebviewWindow) -> Option<Context> {
    context_for(&app,window.label())
}
#[tauri::command]
pub fn screen_editor_image(app: tauri::AppHandle, id: String) -> Result<tauri::ipc::Response, String> {
    if context(&app, &id)?.kind != "image" {
        return Err("No hay una imagen activa".into());
    }
    let editor = session::editor(&app, &id);
    let cached = editor.image.lock().map_err(|_| "Editor ocupado")?.clone();
    if !cached.is_empty() {
        return Ok(tauri::ipc::Response::new(cached));
    }
    let raw = editor.raw_image.lock().map_err(|_| "Editor ocupado")?.clone();
    if let Some(raw) = raw {
        let png = crate::screen_capture::rgba_png(&raw)?;
        *editor.image.lock().map_err(|_| "Editor ocupado")? = png.clone();
        return Ok(tauri::ipc::Response::new(png));
    }
    Ok(tauri::ipc::Response::new(Vec::new()))
}
#[tauri::command]
pub fn screen_editor_ready(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    id: String,
) -> Result<bool, String> {
    // Never show a tool between cancellation's state invalidation and hide.
    let screen = session::screen(&app, window.label());
    let Ok(_gate) = screen.gate.try_lock() else { return Ok(false); };
    let ctx = context(&app, &id)?;
    if !session::editor(&app,&id).configured.load(Ordering::SeqCst) {
        return Ok(false);
    }
    let is_overlay = window.label() == ctx.source_label;
    if !is_overlay && !["screen-tools", "screen-hud"].iter().any(|base| session::label(&id, base) == window.label()) {
        return Err("Vista incorrecta".into());
    }
    if is_overlay && ctx.kind == "video" {
        // Keep tao's WindowFlags::VISIBLE in sync (never bypass via raw ShowWindow,
        // which made tao hide the overlay on the first set_focusable/set_ignore_cursor_events).
        // Keeping WS_EX_NOACTIVATE set while pointer is active avoids stealing focus.
        let focusable = session::editor(&app, &id).current_tool() != "pointer";
        let shown = window.clone();
        window
            .run_on_main_thread(move || {
                let _ = shown.set_focusable(focusable);
                let _ = shown.show();
            })
            .map_err(|e| e.to_string())?;
    } else {
        window.show().map_err(|e| e.to_string())?;
        if is_overlay && ctx.kind == "image" {
            window.set_focus().map_err(|e| e.to_string())?;
        }
    }
    // Focusing the ink window can raise it above other topmost windows.
    // Restore the editable border afterwards so it never disappears behind the image.
    raise_controls(&app);
    if let Ok(mut opening)=session::editor(&app,&id).opening.lock() {
        if let Some((started,shown))=opening.as_mut() {
            if shown.insert(window.label().to_string()) {
                let _=app.state::<crate::storage::Store>().event(&format!("Captura {}: {} mostrar solicitado a {} ms desde apertura del editor",ctx.kind,window.label(),started.elapsed().as_millis()));
            }
        }
    }
    Ok(true)
}
#[tauri::command]
pub fn screen_overlay_layout(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    id: String,
    compact: bool,
) -> Result<(), String> {
    let ctx = context(&app, &id)?;
    let editor = session::editor(&app,&id);
    if window.label()==session::label(&id,"screen-tools") {
        if editor.dragging.load(Ordering::SeqCst){return Ok(());}
        editor.compact.store(compact,Ordering::SeqCst);
        editor.docks.lock().map_err(|_|"Controles ocupados")?.tools.compact=compact;
    }
    let region = editor
        .region
        .lock()
        .map_err(|_| "Editor ocupado")?
        .ok_or("Captura no disponible")?;
    let monitor = editor
        .monitor
        .lock()
        .map_err(|_| "Editor ocupado")?
        .ok_or("Monitor no disponible")?;
    place_controls(&window, &ctx, region, monitor, compact)
}

// Expand only while a panel is visible; the rail stays at the same screen position.
#[tauri::command]
pub async fn screen_overlay_customize(app:tauri::AppHandle,window:tauri::WebviewWindow,id:String,action:String,
    x:Option<f64>,y:Option<f64>,width:Option<f64>,height:Option<f64>,zoom:Option<f64>,compact:Option<bool>,horizontal:Option<bool>) -> Result<serde_json::Value,String> {
    tauri::async_runtime::spawn_blocking(move|| {
        let tools=window.label()==session::label(&id,"screen-tools");
        if !tools && window.label()!=session::label(&id,"screen-hud") {return Err("Vista incorrecta".into());}
        let ctx=context(&app,&id)?; let editor=session::editor(&app,&id);
        let region=editor.region.lock().map_err(|_|"Editor ocupado")?.ok_or("Captura no disponible")?;
        let monitor=editor.monitor.lock().map_err(|_|"Editor ocupado")?.ok_or("Monitor no disponible")?;
        let previous=configured_dock(&app,&ctx,region,monitor,window.label(),false)?;
        let mut all=editor.docks.lock().map_err(|_|"Controles ocupados")?;
        let before=all.clone();
        let dock=all.get_mut(tools);
        match action.as_str() {
            "get" => {},
            "begin" => {
                dock.drag_origin=Some((previous.x,previous.y));
                if tools {
                    editor.panel_open.store(false, Ordering::SeqCst);
                    let _ = crate::floating_window::set_pixel_rects(&window, None, 0);
                }
            },
            "move"|"nudge" => {
                let (dx,dy)=(x.ok_or("Movimiento incorrecto")?,y.ok_or("Movimiento incorrecto")?);
                if !dx.is_finite()||!dy.is_finite()||dx.abs()>100_000.||dy.abs()>100_000. {return Err("Movimiento incorrecto".into());}
                let (ox,oy)=if action=="move" {dock.drag_origin.ok_or("Arrastre finalizado")?}else{(previous.x,previous.y)};
                let next=crate::capture_docks::fit(Region{x:ox+(dx*ctx.scale).round() as i32,y:oy+(dy*ctx.scale).round() as i32,..previous},monitor);
                crate::capture_docks::pin(dock,next,monitor);
            },
            "size" => {
                let (w,h)=(width.ok_or("Tamaño incorrecto")?,height.ok_or("Tamaño incorrecto")?);
                if !w.is_finite()||!h.is_finite()||!(32. ..=1200.).contains(&w)||!(24. ..=1000.).contains(&h) {return Err("Tamaño incorrecto".into());}
                dock.size=Some((w,h));
            },
            "configure" => {
                if let Some(value)=zoom {if !value.is_finite()||!(0.75..=1.5).contains(&value){return Err("Escala incorrecta".into());} dock.zoom=value;}
                if let Some(value)=compact {dock.compact=value;dock.size=None;}
                if let Some(value)=horizontal {dock.horizontal=value;dock.size=None;}
                if tools {
                    editor.panel_open.store(false, Ordering::SeqCst);
                    let _ = crate::floating_window::set_pixel_rects(&window, None, 0);
                }
            },
            "end" => {dock.drag_origin=None;},
            "cancel" => {if let Some((x,y))=dock.drag_origin.take(){crate::capture_docks::pin(dock,Region{x,y,..previous},monitor);}},
            "reset" => {
                dock.anchor=None;dock.drag_origin=None;
                if tools {
                    editor.panel_open.store(false, Ordering::SeqCst);
                    let _ = crate::floating_window::set_pixel_rects(&window, None, 0);
                }
            },
            _=>return Err("Control desconocido".into()),
        }
        let saved=dock.clone();
        let hud_update=if tools && action!="get" && action!="begin" {dependent_hud_update(&ctx,region,monitor,&before,&all)?}else{None};
        drop(all);
        if tools {editor.compact.store(saved.compact,Ordering::SeqCst);}
        let bounds=configured_dock(&app,&ctx,region,monitor,window.label(),false)?;
        // A rail size report must not shrink the window under an open panel: the
        // panel would be clipped and look like it never opened. Closing it re-places.
        let panel=tools&&action=="size"&&editor.panel_open.load(Ordering::SeqCst);
        let mut moved=false;
        if !panel && action!="get" && action!="begin" && (bounds.x,bounds.y,bounds.width,bounds.height)!=(previous.x,previous.y,previous.width,previous.height) {screen::place_window(&window,bounds)?;moved=true;}
        if let Some(bounds)=hud_update {
            if let Some(hud)=app.get_webview_window(&session::label(&id,"screen-hud")) {screen::place_window(&hud,bounds)?;moved=true;}
        }
        // Moving or resizing a dock (collapse, rotate, drag) can reorder topmost windows and put the
        // capture border under the frozen image. Restore the order only when a window really moved:
        // re-raising on every size report made the monitor-sized windows flash.
        if moved {raise_controls(&app);}
        if ["configure","end","cancel","reset","nudge"].contains(&action.as_str()) {
            let store=app.state::<crate::storage::Store>();
            // Update this dock only: an image editor can coexist with a video.
            let mut prefs=store.get::<crate::capture_docks::Docks>("capture_dock_preferences").unwrap_or_default();
            *prefs.get_mut(tools)=saved.clone();store.put("capture_dock_preferences",&prefs)?;
        }
        let edge = crate::capture_docks::edge(bounds, monitor, ctx.scale);
        Ok(serde_json::json!({"zoom":saved.zoom,"compact":saved.compact,"horizontal":saved.horizontal,"edge":edge}))
    }).await.map_err(|e|e.to_string())?
}

// Expand only while a panel is visible; the rail stays at the same screen position.
#[tauri::command]
pub fn screen_tools_panel(app: tauri::AppHandle, window: tauri::WebviewWindow, id: String,
    open: bool, compact: bool, anchor: f64, panel_height: f64, panel_width: Option<f64>, inset: Option<f64>) -> Result<serde_json::Value, String> {
    if window.label() != session::label(&id,"screen-tools") { return Err("Vista incorrecta".into()); }
    let ctx=context(&app,&id)?;
    let editor=session::editor(&app,&id);
    // Opening is a click on the toolbar, which cannot happen during a frame drag
    // (the pointer is captured). A stale drag flag must not hide every panel.
    if !open && editor.dragging.load(Ordering::SeqCst){return Ok(serde_json::json!({"railX":4,"railY":4,"menuX":0,"menuY":0}));}
    editor.compact.store(compact,Ordering::SeqCst);
    let region=editor.region.lock().map_err(|_|"Editor ocupado")?.ok_or("Captura no disponible")?;
    let monitor=editor.monitor.lock().map_err(|_|"Editor ocupado")?.ok_or("Monitor no disponible")?;
    let rail=configured_dock(&app,&ctx,region,monitor,window.label(),compact)?;
    editor.panel_open.store(open,Ordering::SeqCst);
    if !open {
        let _ = crate::floating_window::set_pixel_rects(&window, None, 0);
        place_controls(&window,&ctx,region,monitor,compact)?;
        return Ok(serde_json::json!({"railX":4,"railY":4,"menuX":0,"menuY":0}));
    }
    if !anchor.is_finite() || !panel_height.is_finite() { return Err("Posicion incorrecta".into()); }
    let pad = pixels(4., ctx.scale) as i32;
    let gap = pixels(6., ctx.scale) as i32;
    let dock_x = rail.x + pad;
    let dock_y = rail.y + pad;
    let dock_w = rail.width.saturating_sub((2 * pad) as u32).max(1);
    let dock_h = rail.height.saturating_sub((2 * pad) as u32).max(1);
    let width = pixels(panel_width.unwrap_or(228.).clamp(140., 280.), ctx.scale).min(monitor.width.saturating_sub((2 * pad) as u32));
    let height = pixels(panel_height.clamp(72., 360.), ctx.scale).min(monitor.height.saturating_sub((2 * pad) as u32));
    let inset_px = pixels(inset.unwrap_or(0.).clamp(0., 96.), ctx.scale) as i32;
    let dock_edge = crate::capture_docks::edge(rail, monitor, ctx.scale);
    let is_horizontal = matches!(dock_edge, "bottom" | "top");
    let (menu_x, menu_y, side) = if is_horizontal {
        let centered_x = dock_x + (anchor.clamp(0., 700.) * ctx.scale).round() as i32 - width as i32 / 2;
        let mx = fit_start(centered_x, monitor.x, monitor.width, width, pad);
        let prefer_above = dock_edge == "bottom";
        let above = dock_y + inset_px - height as i32 - gap;
        let below = dock_y + dock_h as i32 - inset_px + gap;
        let (my, s) = if prefer_above {
            if above >= monitor.y + pad { (above, "above") } else { (dock_y + dock_h as i32 + gap, "below") }
        } else if below + height as i32 <= monitor.y + monitor.height as i32 - pad {
            (below, "below")
        } else {
            (dock_y - height as i32 - gap, "above")
        };
        (mx, fit_start(my, monitor.y, monitor.height, height, pad), s)
    } else {
        let prefer_right = dock_edge == "left";
        let right = dock_x + dock_w as i32 - inset_px + gap;
        let left = dock_x + inset_px - width as i32 - gap;
        let (mx, s) = if prefer_right {
            if right + width as i32 <= monitor.x + monitor.width as i32 - pad { (right, "right") } else { (dock_x - width as i32 - gap, "left") }
        } else if left >= monitor.x + pad {
            (left, "left")
        } else {
            (dock_x + dock_w as i32 + gap, "right")
        };
        let centered_y = dock_y + (anchor.clamp(0., 700.) * ctx.scale).round() as i32 - height as i32 / 2;
        (fit_start(mx, monitor.x, monitor.width, width, pad), fit_start(centered_y, monitor.y, monitor.height, height, pad), s)
    };
    let win_x = dock_x.min(menu_x) - pad;
    let win_y = dock_y.min(menu_y) - pad;
    let win_r = (dock_x + dock_w as i32).max(menu_x + width as i32) + pad;
    let win_b = (dock_y + dock_h as i32).max(menu_y + height as i32) + pad;
    screen::place_window(&window, Region { x: win_x, y: win_y, width: (win_r - win_x).max(1) as u32, height: (win_b - win_y).max(1) as u32, ..Default::default() })?;
    // Clip hit-testing strictly to the dock + open popover so transparent dead space never blocks clicks.
    let hit_pad = pixels(4., ctx.scale) as i32;
    let dock_rect = (
        (dock_x - win_x - hit_pad).max(0),
        (dock_y - win_y - hit_pad).max(0),
        dock_x - win_x + dock_w as i32 + hit_pad,
        dock_y - win_y + dock_h as i32 + hit_pad,
    );
    let menu_rect = (
        (menu_x - win_x - hit_pad).max(0),
        (menu_y - win_y - hit_pad).max(0),
        menu_x - win_x + width as i32 + hit_pad,
        menu_y - win_y + height as i32 + hit_pad,
    );
    let _ = crate::floating_window::set_pixel_rects(&window, Some(&[dock_rect, menu_rect]), pixels(16., ctx.scale) as i32);
    Ok(serde_json::json!({
        "railX": (dock_x - win_x) as f64 / ctx.scale,
        "railY": (dock_y - win_y) as f64 / ctx.scale,
        "menuX": (menu_x - win_x) as f64 / ctx.scale,
        "menuY": (menu_y - win_y) as f64 / ctx.scale,
        "side": side
    }))
}

#[tauri::command]
pub fn screen_editor_action(
    app: tauri::AppHandle,
    id: String,
    action: Action,
) -> Result<(), String> {
    let ctx = context(&app, &id)?;
    if ![
        "tool", "color", "width", "font", "undo", "redo", "clear", "delete", "copy", "save", "print",
        "close", "reselect",
    ]
    .contains(&action.action.as_str())
    {
        return Err("Accion desconocida".into());
    }
    if action.action == "tool" {
        let tool = action.value.as_deref().unwrap_or("");
        if ![
            "pointer",
            "pen",
            "line",
            "arrow",
            "rectangle",
            "ellipse", "triangle", "diamond", "hexagon", "star",
            "highlight",
            "text",
            "blur",
        ]
        .contains(&tool)
        {
            return Err("Herramienta desconocida".into());
        }
        let editor = session::editor(&app, &id);
        if let Ok(mut current) = editor.tool.lock() {
            *current = tool.into();
        }
        if ctx.embedded_ink {
            if let Some(overlay) = app.get_webview_window(&ctx.source_label) {
                session::emit_window(&overlay, "screen-frame-locked", tool != "pointer")
                    .map_err(|e| e.to_string())?;
            }
        }
        sync_overlay_input(&app, &ctx)?;
        raise_controls(&app);
    }
    app.emit_to(
        &ctx.source_label,
        "screen-editor-action",
        serde_json::json!({"id":id,"action":action}),
    )
    .map_err(|e| e.to_string())
}
#[tauri::command]
pub fn screen_editor_feedback(
    app: tauri::AppHandle,
    id: String,
    feedback: serde_json::Value,
) -> Result<(), String> {
    let ctx = context(&app, &id)?;
    let editor = session::editor(&app, &id);
    let can_undo = feedback["canUndo"].as_bool().unwrap_or(false);
    let can_redo = feedback["canRedo"].as_bool().unwrap_or(false);
    let has_marks = feedback["count"].as_u64().unwrap_or(0) > 0;
    editor.can_undo.store(can_undo, Ordering::SeqCst);
    editor.can_redo.store(can_redo, Ordering::SeqCst);
    let prev_marks = editor.has_marks.swap(has_marks, Ordering::SeqCst);
    *editor
        .feedback
        .lock()
        .map_err(|_| "Editor ocupado")? = feedback.clone();
    sync_global_undo(&app);
    if ctx.kind == "video" && ctx.embedded_ink && prev_marks != has_marks {
        if let Some(overlay) = app.get_webview_window(&ctx.source_label) {
            let _ = session::emit_window(&overlay, "screen-frame-marks", has_marks);
        }
        let _ = sync_overlay_input(&app, &ctx);
    }
    app.emit_to(
        session::label(&id,"screen-tools"),
        "screen-editor-feedback",
        serde_json::json!({"id":id,"feedback":feedback}),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}
#[tauri::command]
pub fn screen_editor_feedback_get(app:tauri::AppHandle,window:tauri::WebviewWindow) -> serde_json::Value {
    session::editor(&app,window.label()).feedback.lock().unwrap_or_else(|e|e.into_inner()).clone()
}
#[tauri::command]
pub fn screen_editor_print(
    app: tauri::AppHandle,
    id: String,
    window: tauri::WebviewWindow,
) -> Result<(), String> {
    let ctx = context(&app, &id)?;
    if ctx.kind != "image" || window.label() != ctx.source_label {
        return Err("No hay imagen para imprimir".into());
    }
    window.print().map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn screen_image_export_binary(
    app:tauri::AppHandle, window:tauri::WebviewWindow, request:tauri::ipc::Request<'_>,
) -> Result<bool,String> {
    let (id,bytes,action)=binary_export_request(request.body(),
        request.headers().get("x-whispera-session").and_then(|v|v.to_str().ok()),
        request.headers().get("x-whispera-action").and_then(|v|v.to_str().ok()))?;
    // Reuse session/window validation, clipboard retry and close-after-success.
    screen_image_export(app,window,id,bytes,action).await
}
fn binary_export_request(body:&tauri::ipc::InvokeBody,id:Option<&str>,action:Option<&str>) -> Result<(String,Vec<u8>,String),String> {
    let id=id.filter(|v|!v.is_empty() && v.len()<=128).ok_or("Captura no disponible")?;
    let action=action.filter(|v|matches!(*v,"copy"|"save")).ok_or("Accion desconocida")?;
    let valid_size=|len:usize|len>0 && len<=64*1024*1024;
    let bytes=match body {
        tauri::ipc::InvokeBody::Raw(bytes) if valid_size(bytes.len()) => bytes.clone(),
        // Tauri's postMessage fallback serializes the same ArrayBuffer as JSON.
        // Accept only byte values, without retrying a possibly completed export.
        tauri::ipc::InvokeBody::Json(serde_json::Value::Array(values)) if valid_size(values.len()) => {
            values.iter().map(|v|v.as_u64().and_then(|n|u8::try_from(n).ok()))
                .collect::<Option<Vec<u8>>>().ok_or("Imagen no disponible")?
        },
        _ => return Err("Imagen no disponible".into()),
    };
    Ok((id.into(),bytes,action.into()))
}

#[tauri::command]
pub async fn screen_image_export(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    id: String,
    bytes: Vec<u8>,
    action: String,
) -> Result<bool, String> {
    let logger = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let ctx = context(&app, &id)?;
        if ctx.kind != "image" || window.label() != ctx.source_label || bytes.len() > 64 * 1024 * 1024 {
            return Err("Imagen no disponible".into());
        }
        let started=Instant::now();
        let rgba = if bytes.is_empty() {
            let editor = session::editor(&app, &id);
            let raw = editor.raw_image.lock().map_err(|_| "Editor ocupado")?.clone();
            if let Some(raw) = raw {
                crate::screen_capture::round_rgba(raw, ctx.scale)?
            } else {
                let stored = editor.image.lock().map_err(|_| "Editor ocupado")?.clone();
                crate::screen_capture::rounded_image(&stored, ctx.scale)?
            }
        } else {
            crate::screen_capture::rounded_image(&bytes, ctx.scale)?
        };
        if rgba.width() > 8192 || rgba.height() > 8192 {
            return Err("Imagen demasiado grande".into());
        }
        let bytes=crate::screen_capture::rgba_png(&rgba)?;
        let prepared_ms=started.elapsed().as_millis();
        // Escape/cancel must not let an old conversion overwrite a newer clipboard.
        context(&app,&id)?;
        let saved_path = match action.as_str() {
            "copy" => {
                let copying=Instant::now();
                #[cfg(windows)]
                {
                    let dib=crate::image_clipboard::bitmap(&rgba)?;
                    retry_clipboard_image(||crate::image_clipboard::write(&bytes,&dib))?;
                }
                #[cfg(not(windows))]
                {
                    let image=tauri::image::Image::new(rgba.as_raw(),rgba.width(),rgba.height());
                    retry_clipboard_image(||app.clipboard().write_image(&image).map_err(|e|e.to_string()))?;
                }
                let copied_ms=copying.elapsed().as_millis();let closing=Instant::now();
                // Clipboard success releases the desktop before optional disk/history work.
                screen::finish_image(app.clone(), &id)?;
                let _=app.state::<crate::storage::Store>().event(&format!("Captura copiada: preparacion {prepared_ms} ms; portapapeles {copied_ms} ms; cierre {} ms",closing.elapsed().as_millis()));
                let archived = (|| -> Result<(), String> {
                    let root = app.path().app_cache_dir().map_err(|e| e.to_string())?.join("screenshots");
                    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
                    let path = root.join(format!("{}.png", uuid::Uuid::new_v4()));
                    fs::write(&path, &bytes).map_err(|e| e.to_string())?;
                    crate::capture_history::remember(&app.state::<crate::storage::Store>(), "image", &path)
                })();
                if let Err(error) = archived {
                    let _ = app.state::<crate::storage::Store>().event(&format!("Captura copiada; no se pudo guardar en el historial: {error}"));
                }
                return Ok(true);
            }
            "save" => {
                let path = app
                    .dialog()
                    .file()
                    .add_filter("Imagen PNG", &["png"])
                    .set_file_name("Whispera.png")
                    .set_parent(&window)
                    .blocking_save_file();
                let Some(path) = path else {
                    return Ok(false);
                };
                context(&app,&id)?;
                let path = path.into_path().map_err(|e| e.to_string())?;
                fs::write(&path, &bytes).map_err(|e| e.to_string())?;
                path
            }
            _ => return Err("Accion desconocida".into()),
        };
        screen::finish_image(app.clone(),&id)?;
        if let Err(error) = crate::capture_history::remember(
            &app.state::<crate::storage::Store>(),
            "image",
            &saved_path,
        ) {
            let _ = app.state::<crate::storage::Store>().event(&format!("Captura guardada; no se pudo actualizar el historial: {error}"));
        }
        Ok(true)
    })
    .await
    .map_err(|e| e.to_string())?;
    if let Err(error) = &result {
        let _ = logger.state::<crate::storage::Store>().event(&format!("Exportar captura: {error}"));
    }
    result
}

fn retry_clipboard_image(mut write: impl FnMut() -> Result<(), String>) -> Result<(), String> {
    for attempt in 0..5 {
        match write() {
            Ok(()) => return Ok(()),
            Err(error) if attempt == 4 => return Err(format!("No se pudo copiar la captura: {error}. La imagen sigue abierta para reintentar.")),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(40)),
        }
    }
    unreachable!()
}

#[cfg(test)]
mod clipboard_export_tests {
    use super::retry_clipboard_image;

    #[test]
    fn transient_clipboard_contention_recovers() {
        let mut attempts = 0;
        let result = retry_clipboard_image(|| {
            attempts += 1;
            if attempts < 3 { Err("clipboard occupied".into()) } else { Ok(()) }
        });
        assert!(result.is_ok());
        assert_eq!(attempts, 3);
    }

    #[test]
    fn persistent_failure_is_bounded_and_keeps_retry_available() {
        let mut attempts = 0;
        let error = retry_clipboard_image(|| { attempts += 1; Err("clipboard occupied".into()) }).unwrap_err();
        assert_eq!(attempts, 5);
        assert!(error.contains("reintentar"));
    }
}
#[tauri::command]
pub async fn screen_video_snapshot(app: tauri::AppHandle, window: tauri::WebviewWindow, id: String) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let screen = app.state::<screen::Screen>();
        let _gate = screen.gate.lock().map_err(|_| "Captura ocupada")?;
        let ctx = context(&app, &id)?;
        if ctx.kind != "video" || !["screen-hud", "screen-tools"].iter().any(|base| session::label(&id, base) == window.label()) {
            return Err("No hay un video para capturar".into());
        }
        if !["recording", "paused"].contains(&screen.state.lock().map_err(|_| "Estado ocupado")?.phase.as_str()) {
            return Err("El video no esta activo".into());
        }
        let region = session::editor(&app,&id).region.lock().map_err(|_| "Editor ocupado")?
            .as_ref().copied().ok_or("Area de captura no disponible")?;
        // Keep live ink in this still frame; protected tools/HUD are excluded by Windows.
        let bytes = screenshot(&app, region, false)?;
        let bytes = crate::screen_capture::rounded_png(&bytes, ctx.scale)?;
        let root = app.path().app_cache_dir().map_err(|e| e.to_string())?.join("screenshots");
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let path = root.join(format!("{}.png", uuid::Uuid::new_v4()));
        fs::write(&path, &bytes).map_err(|e| e.to_string())?;
        crate::capture_history::remember(&app.state::<crate::storage::Store>(), "image", &path)?;
        let image = tauri::image::Image::from_bytes(&bytes).map_err(|e| e.to_string())?;
        app.clipboard().write_image(&image).map_err(|e| format!("Captura guardada, pero no se pudo copiar: {e}"))?;
        Ok(true)
    }).await.map_err(|e| e.to_string())?
}
fn sample_region(area: Region, scale: f64, rect: Rect) -> Result<Region, String> {
    if ![rect.x, rect.y, rect.width, rect.height]
        .iter()
        .all(|v| v.is_finite())
        || rect.x < 0.
        || rect.y < 0.
        || rect.width < 1.
        || rect.height < 1.
    {
        return Err("Area de difuminado invalida".into());
    }
    let x = (rect.x * scale).round() as u32;
    let y = (rect.y * scale).round() as u32;
    let width = (rect.width * scale).round() as u32;
    let height = (rect.height * scale).round() as u32;
    if x.saturating_add(width) > area.width || y.saturating_add(height) > area.height {
        return Err("El difuminado debe quedar dentro de la captura".into());
    }
    Ok(Region {
        x: area.x + x as i32,
        y: area.y + y as i32,
        width,
        height,
        ..area
    })
}
#[tauri::command]
pub async fn screen_editor_sample(
    app: tauri::AppHandle,
    id: String,
    rect: Rect,
) -> Result<Vec<u8>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let ctx = context(&app, &id)?;
        let area = session::editor(&app,&id)
            .region
            .lock()
            .map_err(|_| "Editor ocupado")?
            .ok_or("Captura no disponible")?;
        let bytes = screenshot(&app, sample_region(area, ctx.scale, rect)?, false)?;
        context(&app, &id)?;
        Ok(bytes)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[cfg(test)]
mod tests {
    #[test]
    fn measured_fullscreen_tools_center_after_collapse() {
        for scale in [1.,1.25,1.5,2.] {
            let monitor=Region{x:-1920,y:-200,width:1920,height:1080,..Default::default()};
            for horizontal in [false,true] {
                for compact in [false,true] {
                    let length=if compact {170.}else{550.};
                    let size=if horizontal {(length,50.)}else{(50.,length)};
                    let dock=crate::capture_docks::Dock{horizontal,compact,size:Some(size),zoom:0.85,..Default::default()};
                    let result=measured_tool_bounds(monitor,monitor,scale,&dock,false);
                    assert!(result.x>=monitor.x&&result.y>=monitor.y);
                    assert!(result.x+result.width as i32<=monitor.x+monitor.width as i32);
                    assert!(result.y+result.height as i32<=monitor.y+monitor.height as i32);
                    assert_eq!(result.y,monitor.y+monitor.height as i32-result.height as i32-pixels(16.,scale) as i32);
                    assert!((result.x+result.width as i32/2-(monitor.x+960)).abs()<=1);
                }
            }
        }
    }
    #[test]
    fn almost_full_screen_tools_stay_at_a_side_with_taskbar_excluded() {
        for scale in [1.,1.25,1.5,2.] {
            for bottom in [20,40,80] {
                let monitor=Region{x:-1920,y:-200,width:1920,height:1080,..Default::default()};
                let region=Region{height:1080-bottom,..monitor};
                let tools=tool_bounds(region,monitor,scale,false);
                assert!(tools.x<=monitor.x+pixels(12.,scale) as i32 || tools.x+tools.width as i32>=monitor.x+monitor.width as i32-pixels(12.,scale) as i32,"{tools:?}");
            }
        }
    }
    #[test]
    fn video_bar_does_not_cover_drawing_tools_for_narrow_regions() {
        for scale in [1., 1.25, 1.5, 2.] {
            let monitor = Region { x: -800, y: -100, width: 800, height: 600, ..Default::default() };
            for (x,y) in [(-790,-90),(-410,170),(-100,400)] {
                let region = Region { x, y, width: 64, height: 64, ..Default::default() };
                let hud = hud_anchor(region, monitor, scale, 0.85).0;
                let tools = tool_bounds(region, monitor, scale, false);
                assert!(hud.x + hud.width as i32 <= tools.x
                    || tools.x + tools.width as i32 <= hud.x
                    || hud.y + hud.height as i32 <= tools.y
                    || tools.y + tools.height as i32 <= hud.y,
                    "HUD {hud:?} covers tools {tools:?} at {scale}");
            }
        }
    }
    use super::*;
    #[test]
    #[cfg(windows)]
    #[ignore = "Creates native test windows; run explicitly on Windows"]
    fn live_controls_move_together_without_resizing_showing_or_taking_focus() {
        use windows::{core::w,Win32::{Foundation::HWND,UI::WindowsAndMessaging::{CreateWindowExW,DestroyWindow,GetForegroundWindow,GetWindowRect,IsWindowVisible,WS_POPUP,WS_EX_TOOLWINDOW}}};
        struct Owned(HWND);impl Drop for Owned{fn drop(&mut self){unsafe{let _=DestroyWindow(self.0);}}}
        unsafe {
            let tools=Owned(CreateWindowExW(WS_EX_TOOLWINDOW,w!("STATIC"),w!("Whispera tools movement test"),WS_POPUP,10,20,50,450,None,None,None,None).unwrap());
            let hud=Owned(CreateWindowExW(WS_EX_TOOLWINDOW,w!("STATIC"),w!("Whispera HUD movement test"),WS_POPUP,100,300,260,56,None,None,None,None).unwrap());
            let foreground=GetForegroundWindow();
            for (tx,ty,hx,hy) in [(150,120,210,600),(-1800,-400,-1700,-200),(30,40,80,90)] {
                move_native_controls(&[(tools.0,tx,ty),(hud.0,hx,hy)]).unwrap();
                for (window,x,y,width,height) in [(tools.0,tx,ty,50,450),(hud.0,hx,hy,260,56)] {
                    let mut rect=Default::default();GetWindowRect(window,&mut rect).unwrap();
                    assert_eq!((rect.left,rect.top,rect.right-rect.left,rect.bottom-rect.top),(x,y,width,height));
                    assert!(!IsWindowVisible(window).as_bool());
                }
                assert_eq!(GetForegroundWindow(),foreground);
            }
        }
    }
    #[test]
    fn detaching_selector_owner_identifies_session_tools() {
        assert_eq!(owned_tools("screen-select-0").as_deref(), Some("screen-tools"));
        assert_eq!(owned_tools("image-select-1").as_deref(), Some("image-tools"));
        for label in ["screen-tools", "screen-freeze-1", "main"] {
            assert_eq!(owned_tools(label), None, "{label}");
        }
    }
    #[test]
    fn closing_or_resizing_still_image_preserves_the_video_editor() {
        let video=Editor::default();let image=Editor::default();
        let video_region=Region{x:40,y:50,width:320,height:200,..Default::default() };
        *video.region.lock().unwrap()=Some(video_region);
        *video.feedback.lock().unwrap()=serde_json::json!({"tool":"pen","count":3});
        video.configured.store(true,Ordering::SeqCst);
        *image.region.lock().unwrap()=Some(Region{x:100,y:80,width:180,height:120,..Default::default() });
        *image.image.lock().unwrap()=vec![1,2,3];
        *image.region.lock().unwrap()=Some(Region{x:-500,y:150,width:280,height:170,..Default::default() });
        image.clear();
        assert_eq!(*video.region.lock().unwrap(),Some(video_region));
        assert_eq!(*video.feedback.lock().unwrap(),serde_json::json!({"tool":"pen","count":3}));
        assert!(video.configured.load(Ordering::SeqCst));
        assert!(image.region.lock().unwrap().is_none());assert!(image.image.lock().unwrap().is_empty());
    }
    #[test]
    #[cfg(windows)]
    #[ignore = "Creates native test windows; run explicitly on Windows"]
    fn native_border_is_raised_even_when_both_windows_are_already_topmost() {
        use windows::{core::w,Win32::{Foundation::HWND,UI::WindowsAndMessaging::{CreateWindowExW,DestroyWindow,GetForegroundWindow,GetWindow,GetWindowRect,GW_HWNDPREV,WS_POPUP,WS_EX_TOOLWINDOW}}};
        struct Owned(HWND);impl Drop for Owned{fn drop(&mut self){unsafe{let _=DestroyWindow(self.0);}}}
        unsafe {
            // Hidden windows test the native ordering without drawing on the user's desktop.
            let frame=Owned(CreateWindowExW(WS_EX_TOOLWINDOW,w!("STATIC"),w!("Whispera frame test"),WS_POPUP,10,20,100,80,None,None,None,None).unwrap());
            let ink=Owned(CreateWindowExW(WS_EX_TOOLWINDOW,w!("STATIC"),w!("Whispera ink test"),WS_POPUP,10,20,100,80,None,None,None,None).unwrap());
            fn above(first:HWND,second:HWND)->bool {
                let mut cursor=second;
                for _ in 0..4096 {match unsafe{GetWindow(cursor,GW_HWNDPREV)}{Ok(next) if !next.0.is_null()=>{if next==first{return true;}cursor=next;},_=>break}}
                false
            }
            let foreground=GetForegroundWindow();let mut original=Default::default();GetWindowRect(frame.0,&mut original).unwrap();
            raise_native(frame.0).unwrap();raise_native(ink.0).unwrap();assert!(above(ink.0,frame.0));
            // Repeated focus/resize cycles must keep the same frame HWND above the ink.
            for _ in 0..4 {raise_native(frame.0).unwrap();assert!(above(frame.0,ink.0));raise_native(ink.0).unwrap();}
            raise_native(frame.0).unwrap();assert!(above(frame.0,ink.0));
            let mut current=Default::default();GetWindowRect(frame.0,&mut current).unwrap();
            assert_eq!((original.left,original.top,original.right,original.bottom),(current.left,current.top,current.right,current.bottom));
            assert_eq!(GetForegroundWindow(),foreground);
        }
    }
    #[test]
    #[cfg(windows)]
    fn frozen_desktop_cannot_cover_border_or_ink_on_outside_click() {
        use windows::{core::w,Win32::{Foundation::HWND,UI::WindowsAndMessaging::{CreateWindowExW,DestroyWindow,GetWindow,GW_HWNDPREV,WS_POPUP,WS_VISIBLE,WS_EX_TOOLWINDOW,WS_EX_NOACTIVATE}}};
        struct Owned(HWND);impl Drop for Owned{fn drop(&mut self){unsafe{let _=DestroyWindow(self.0);}}}
        unsafe {
            // Exercise real top-level ordering, off-screen without activation.
            let frozen=Owned(CreateWindowExW(WS_EX_TOOLWINDOW|WS_EX_NOACTIVATE,w!("STATIC"),w!("Whispera frozen layer test"),WS_POPUP|WS_VISIBLE,-32000,-32000,100,100,None,None,None,None).unwrap());
            let frame=Owned(CreateWindowExW(WS_EX_TOOLWINDOW|WS_EX_NOACTIVATE,w!("STATIC"),w!("Whispera frame layer test"),WS_POPUP|WS_VISIBLE,-32000,-32000,50,50,None,None,None,None).unwrap());
            let ink=Owned(CreateWindowExW(WS_EX_TOOLWINDOW|WS_EX_NOACTIVATE,w!("STATIC"),w!("Whispera ink layer test"),WS_POPUP|WS_VISIBLE,-32000,-32000,50,50,None,None,None,None).unwrap());
            raise_native(frozen.0).unwrap();raise_native(frame.0).unwrap();raise_native(ink.0).unwrap();
            fn above(first:HWND,second:HWND)->bool {
                let mut cursor=second;
                for _ in 0..4096 {match unsafe{GetWindow(cursor,GW_HWNDPREV)}{Ok(next) if !next.0.is_null()=>{if next==first{return true;}cursor=next;},_=>break}}false
            }
            // Baseline: promoting an independent frozen window covers the frame.
            raise_native(frozen.0).unwrap();assert!(!above(frame.0,frozen.0));
            raise_native(frame.0).unwrap();raise_native(ink.0).unwrap();
            freeze_native_order(frozen.0,true).unwrap();
            for _ in 0..5 {
                raise_native(frozen.0).unwrap();assert!(above(frame.0,frozen.0));assert!(above(ink.0,frozen.0));
                raise_native(frame.0).unwrap();assert!(above(frame.0,frozen.0));
            }
            freeze_native_order(frozen.0,false).unwrap();
            raise_native(frozen.0).unwrap();assert!(!above(frame.0,frozen.0));
        }
    }
    #[test]
    fn capture_docks_fit_edges_and_center_compact_toolbar() {
        for scale in [1., 1.25, 1.5, 2.] {
            for (x, y, width, height) in [
                (0, 0, 1920, 1080),
                (-1920, -500, 1920, 1080),
                (0, 0, 800, 600),
            ] {
                let monitor = Region {
                    x,
                    y,
                    width,
                    height,
                ..Default::default() };
                for (rx, ry, rw, rh) in [
                    (x, y, width, height),
                    (x + 20, y + 20, 180, 140),
                    (x + width as i32 - 220, y + height as i32 - 160, 200, 140),
                    (x + width as i32 / 2, y + height as i32 / 2, 64, 64),
                ] {
                    let region = Region {
                        x: rx,
                        y: ry,
                        width: rw,
                        height: rh,
                    ..Default::default() };
                    let hud_scale = fit_hud_scale(region, monitor, scale, 0.85);
                    let hud_above = hud_anchor(region, monitor, scale, hud_scale).1;
                    let ctx = Context {
                        id: "test".into(),
                        kind: "video".into(),
                        rect:Rect{x:(rx-x) as f64/scale,y:(ry-y) as f64/scale,width:rw as f64/scale,height:rh as f64/scale},
                        monitor_width:width as f64/scale,
                        monitor_height:height as f64/scale,
                        source_label:"screen-select-0".into(),
                        embedded_ink: true,
                        width: rw as f64 / scale,
                        height: rh as f64 / scale,
                        scale,
                        frame_color: "#ffffff".into(),
                        hud_scale,
                        hud_above,
                    };
                    for label in ["screen-tools", "screen-hud"] {
                        let full = dock_bounds(&ctx, region, monitor, label, false).unwrap();
                        let small = dock_bounds(&ctx, region, monitor, label, true).unwrap();
                        for dock in [full, small] {
                            assert!(
                                dock.x >= x
                                    && dock.y >= y
                                    && dock.x + dock.width as i32 <= x + width as i32
                                    && dock.y + dock.height as i32 <= y + height as i32,
                                "{label}: {dock:?} / {monitor:?} at {scale}"
                            );
                        }
                        if label == "screen-tools" {
                            let gap = pixels(10., scale) as i32;
                            if small.x + small.width as i32 <= region.x || small.x >= region.x + region.width as i32 {
                                assert_eq!(small.y, fit_start(region.y + (region.height as i32-small.height as i32)/2, monitor.y, monitor.height, small.height, gap));
                            }
                        } else {
                            assert_eq!(full, small);

                        }
                    }
                }
            }
        }
    }
    #[test]
    fn hud_stays_centered_below_when_there_is_room() {
        let monitor = Region { x: 0, y: 0, width: 1920, height: 1080, ..Default::default() };
        let region = Region { x: 400, y: 200, width: 800, height: 500, ..Default::default() };
        let hud = hud_anchor(region, monitor, 1., 0.85).0;
        assert_eq!(hud.x + hud.width as i32 / 2, region.x + region.width as i32 / 2);
        assert!(hud.y > region.y + region.height as i32);
    }
    #[test]
    fn binary_export_preserves_bytes_and_rejects_invalid_envelopes() {
        use tauri::ipc::InvokeBody;
        let body=InvokeBody::Raw(vec![0,1,127,255]);
        for action in ["copy","save"] {
            let (id,bytes,parsed)=binary_export_request(&body,Some("test-session"),Some(action)).unwrap();
            assert_eq!(id,"test-session");assert_eq!(bytes,[0,1,127,255]);assert_eq!(parsed,action);
            let fallback=InvokeBody::Json(serde_json::json!([0,1,127,255]));
            assert_eq!(binary_export_request(&fallback,Some("test-session"),Some(action)).unwrap(),(id,bytes,parsed));
        }
        assert!(binary_export_request(&body,None,Some("copy")).is_err());
        assert!(binary_export_request(&body,Some(""),Some("copy")).is_err());
        assert!(binary_export_request(&body,Some(&"x".repeat(129)),Some("copy")).is_err());
        for action in [None,Some("delete"),Some("Copy")] {assert!(binary_export_request(&body,Some("test"),action).is_err());}
        for body in [InvokeBody::Json(serde_json::json!([256])),InvokeBody::Json(serde_json::json!([-1])),InvokeBody::Json(serde_json::json!([1.5])),InvokeBody::Json(serde_json::json!(["1"])),InvokeBody::Json(serde_json::json!({"bytes":[1]})),InvokeBody::Raw(vec![]),InvokeBody::Raw(vec![0;64*1024*1024+1])] {
            assert!(binary_export_request(&body,Some("test"),Some("copy")).is_err());
        }
    }
    #[test]
    fn measured_toolbar_resize_repositions_only_automatic_hud() {
        let monitor=Region{x:0,y:0,width:1920,height:1080,..Default::default()};
        for x in [0,1220] {
            let region=Region{x,y:0,width:700,height:1080,..Default::default()};
            let ctx=Context{id:"test".into(),kind:"image".into(),width:700.,height:1080.,scale:1.,frame_color:"#ffffff".into(),hud_scale:1.,hud_above:false,rect:Rect{x:x as f64,y:0.,width:700.,height:1080.},monitor_width:1920.,monitor_height:1080.,source_label:"screen-select-0".into(),embedded_ink:true};
            let mut before=crate::capture_docks::Docks::default();
            before.tools.size=Some((50.,450.)); before.hud.size=Some((420.,56.));
            let mut after=before.clone(); after.tools.size=Some((78.,680.));
            let updated=dependent_hud_update(&ctx,region,monitor,&before,&after).unwrap().expect("toolbar measurement must invalidate dependent HUD placement");
            let tools=measured_tool_bounds(region,monitor,1.,&after.tools,false);
            assert_eq!(intersection(updated,tools),0);
            assert_eq!(intersection(updated,region),0);
            assert!(dependent_hud_update(&ctx,region,monitor,&after,&after).unwrap().is_none(),"unchanged geometry must not move a native window");
            after.hud.drag_origin=Some((updated.x,updated.y));
            assert!(dependent_hud_update(&ctx,region,monitor,&before,&after).unwrap().is_none());
            after.hud.drag_origin=None;
            crate::capture_docks::pin(&mut after.hud,updated,monitor);
            assert!(dependent_hud_update(&ctx,region,monitor,&before,&after).unwrap().is_none(),"manual HUD position wins");
        }
    }
    #[test]
    fn docks_use_free_space_instead_of_covering_left_edge_capture() {
        for scale in [1., 1.25, 1.5, 2.] {
            let monitor = Region { x: -1920, y: -300, width: 1920, height: 1080, ..Default::default() };
            let region = Region { x: -1920, y: -300, width: 700, height: 1080, ..Default::default() };
            for compact in [false, true] {
                let tools = tool_bounds(region, monitor, scale, compact);
                let hud = hud_anchor(region, monitor, scale, 0.85).0;
                assert_eq!(intersection(tools, region), 0);
                assert_eq!(intersection(hud, region), 0);
                assert_eq!(intersection(hud, tools), 0);
            }
        }
    }
    #[test]
    fn blur_sampling_stays_inside_capture_at_scaled_negative_origin() {
        let area = Region {
            x: -1920,
            y: 0,
            width: 1200,
            height: 900,
        ..Default::default() };
        assert_eq!(
            sample_region(
                area,
                1.5,
                Rect {
                    x: 20.,
                    y: 10.,
                    width: 100.,
                    height: 60.
                }
            )
            .unwrap(),
            Region {
                x: -1890,
                y: 15,
                width: 150,
                height: 90,
            ..Default::default() }
        );
        for x in [-1., f64::NAN, 800.] {
            assert!(sample_region(
                area,
                1.5,
                Rect {
                    x,
                    y: 0.,
                    width: 100.,
                    height: 60.
                }
            )
            .is_err());
        }
    }
}
