use serde::Deserialize;
#[cfg(target_os = "windows")]
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, SetWindowRgn, RGN_OR,
};
#[cfg(target_os = "windows")]
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_NCRENDERING_POLICY, DWMWA_SYSTEMBACKDROP_TYPE},
    UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
    UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_EXSTYLE, GWL_STYLE,
        HWND_TOPMOST, STYLESTRUCT, SWP_FRAMECHANGED, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, WM_NCACTIVATE, WM_NCDESTROY,
        WM_NCPAINT, WM_STYLECHANGING,
    },
};
#[derive(Deserialize)]
pub struct HitRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[tauri::command]
pub async fn recorder_region(window: tauri::WebviewWindow, rects: Vec<HitRect>) -> Result<(), String> {
    if !(["recorder", "library"].contains(&window.label()) || window.label().starts_with("media-"))
        || rects.is_empty()
        || rects.len() > 32
    {
        return Err("Region no valida".into());
    }
    let bound = if window.label() == "library" {
        16384.
    } else {
        2000.
    };
    if rects.iter().any(|r| {
        [r.x, r.y, r.width, r.height].iter().any(|v| !v.is_finite())
            || r.width <= 0.
            || r.height <= 0.
            || r.width > bound
            || r.height > bound
            || r.x.abs() > bound
            || r.y.abs() > bound
    }) {
        return Err("Coordenadas invalidas".into());
    }
    #[cfg(target_os = "macos")]
    return macos::region(window, rects);
    #[cfg(target_os = "linux")]
    return linux::region(window, rects);
    #[cfg(target_os = "windows")]
    {
        let clone = window.clone();
        let (send, receive) = tokio::sync::oneshot::channel();
        window
            .run_on_main_thread(move || {
                let result = (|| -> Result<(), String> {
                let raw = clone.hwnd().map_err(|e| e.to_string())?;
                let dpi = clone.scale_factor().unwrap_or(1.);
                unsafe {
                    let region = CreateRectRgn(0, 0, 0, 0);
                    if region.0.is_null() {
                        return Err("No se pudo crear la region interactiva".into());
                    }
                    for r in rects {
                        let part = CreateRoundRectRgn(
                            ((r.x - 5.) * dpi).floor() as i32,
                            ((r.y - 5.) * dpi).floor() as i32,
                            ((r.x + r.width + 5.) * dpi).ceil() as i32,
                            ((r.y + r.height + 5.) * dpi).ceil() as i32,
                            (12. * dpi) as i32,
                            (12. * dpi) as i32,
                        );
                        if part.0.is_null() {
                            let _ = DeleteObject(region.into());
                            return Err("No se pudo crear la region del panel".into());
                        }
                        let combined = CombineRgn(Some(region), Some(region), Some(part), RGN_OR);
                        let _ = DeleteObject(part.into());
                        if combined.0 == 0 {
                            let _ = DeleteObject(region.into());
                            return Err("No se pudo combinar la region del panel".into());
                        }
                    }
                    // Windows owns the region only after successful SetWindowRgn.
                    if SetWindowRgn(HWND(raw.0), Some(region), true) == 0 {
                        let _ = DeleteObject(region.into());
                        return Err("No se pudo aplicar la region interactiva".into());
                    }
                }
                Ok(())
                })();
                let _ = send.send(result);
            })
            .map_err(|e| e.to_string())?;
        // Do not acknowledge a region that is only queued, not yet applied.
        receive.await.map_err(|e| e.to_string())?
    }
}
#[tauri::command]
pub fn recorder_size(window: tauri::WebviewWindow, scale: f64) -> Result<(), String> {
    if window.label() != "recorder" || !scale.is_finite() || !(0.6..=1.25).contains(&scale) {
        return Err("Tamano invalido".into());
    }
    window
        .set_size(tauri::LogicalSize::new(520. * scale, 520. * scale))
        .map_err(|e| e.to_string())
}

/// Lets the mouse reach whatever is below the whole window.
pub fn click_through(window: &tauri::WebviewWindow, enabled: bool) -> tauri::Result<()> {
    // Tao aborts the process when the window has not been shown yet.
    #[cfg(target_os = "linux")]
    return linux::click_through(window, enabled);
    #[cfg(not(target_os = "linux"))]
    window.set_ignore_cursor_events(enabled)
}

/// Applies an exact physical-pixel hit region (union of rounded rectangles) or clears it (`None`).
/// Used by `screen-tools` when expanded for a popover so transparent dead space never blocks clicks.
pub(crate) fn set_pixel_rects(
    window: &tauri::WebviewWindow,
    rects: Option<&[(i32, i32, i32, i32)]>,
    radius: i32,
) -> Result<(), String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, rects, radius);
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        let clone = window.clone();
        let owned = rects.map(|r| r.to_vec());
        window
            .run_on_main_thread(move || unsafe {
                let Ok(raw) = clone.hwnd() else { return; };
                let hwnd = HWND(raw.0);
                let Some(rects) = owned else {
                    let _ = SetWindowRgn(hwnd, None, false);
                    return;
                };
                if rects.is_empty() {
                    let _ = SetWindowRgn(hwnd, None, false);
                    return;
                }
                let region = CreateRectRgn(0, 0, 0, 0);
                if region.0.is_null() {
                    return;
                }
                for (l, t, r, b) in rects {
                    let part = CreateRoundRectRgn(l, t, r, b, radius, radius);
                    if part.0.is_null() {
                        let _ = DeleteObject(region.into());
                        return;
                    }
                    let combined = CombineRgn(Some(region), Some(region), Some(part), RGN_OR);
                    let _ = DeleteObject(part.into());
                    if combined.0 == 0 {
                        let _ = DeleteObject(region.into());
                        return;
                    }
                }
                if SetWindowRgn(hwnd, Some(region), true) == 0 {
                    let _ = DeleteObject(region.into());
                }
            })
            .map_err(|e| e.to_string())
    }
}

#[cfg(any(target_os = "windows", test))]
fn popup_styles(style: u32, extended: u32) -> (u32, u32) {
    // Same popup contract as _aplicar_sin_bordes_win32 in the original app.
    // Preserve WebView2's compositor flags instead of adding WS_EX_LAYERED.
    let style = (style & 0x10000000) | 0x80000000 | 0x06000000;
    let extended = (extended & !(0x00040000 | 0x00000100 | 0x00000200)) | 0x80 | 0x08;
    (style, extended)
}

#[cfg(any(target_os = "windows", test))]
const WS_VISIBLE_BIT: u32 = 0x10000000;

/// Style restores (Tao re-applies its cached styles on focus, drag and size updates) must
/// never change visibility: only ShowWindow/SetWindowPos may. Otherwise a hidden floating
/// window comes back as WS_VISIBLE with its 0x0 region, invisible to the user but still
/// rendering, polling and keeping the watchdog awake.
#[cfg(any(target_os = "windows", test))]
fn guarded_style(old: u32, new: u32) -> u32 {
    (popup_styles(new, 0).0 & !WS_VISIBLE_BIT) | (old & WS_VISIBLE_BIT)
}

/// Whether the window is really on screen: WS_VISIBLE and a non-empty region.
/// Hidden floating windows keep a 0x0 region, so a stray WS_VISIBLE does not count.
#[cfg(target_os = "windows")]
pub fn on_screen(window: &tauri::WebviewWindow) -> bool {
    use windows::Win32::{Foundation::RECT, Graphics::Gdi::{GetWindowRgnBox, NULLREGION}, UI::WindowsAndMessaging::IsWindowVisible};
    let Ok(raw) = window.hwnd() else { return false; };
    let hwnd = HWND(raw.0);
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() { return false; }
        let mut rect = RECT::default();
        GetWindowRgnBox(hwnd, &mut rect) != NULLREGION
    }
}
#[cfg(not(target_os = "windows"))]
pub fn on_screen(window: &tauri::WebviewWindow) -> bool {
    window.is_visible().unwrap_or(false)
}

#[cfg(target_os = "windows")]
fn is_collapsed(window: &tauri::WebviewWindow) -> bool {
    use windows::Win32::{Foundation::RECT, Graphics::Gdi::{GetWindowRgnBox, NULLREGION}, UI::WindowsAndMessaging::IsWindowVisible};
    let Ok(raw) = window.hwnd() else { return false; };
    unsafe {
        let hwnd = HWND(raw.0);
        let mut rect = RECT::default();
        IsWindowVisible(hwnd).as_bool() && GetWindowRgnBox(hwnd, &mut rect) == NULLREGION
    }
}

/// Hides a window left WS_VISIBLE with an empty region.
#[cfg(target_os = "windows")]
pub fn heal_collapsed(window: &tauri::WebviewWindow) -> bool {
    if !is_collapsed(window) {
        return false;
    }
    let current = window.clone();
    let _ = window.run_on_main_thread(move || {
        if is_collapsed(&current) {
            let _ = hide_passive_on_main(&current);
        }
    });
    true
}
#[cfg(not(target_os = "windows"))]
pub fn heal_collapsed(_window: &tauri::WebviewWindow) -> bool {
    false
}

/// WS_EX_NOACTIVATE: showing or clicking the window never takes the keyboard from the
/// application the user is dictating into, so the paste finds its field still focused.
#[cfg(any(target_os = "windows", test))]
const NO_ACTIVATE: u32 = 0x08000000;

#[cfg(any(target_os = "windows", test))]
fn extended_style(extended: u32, passive: bool) -> u32 {
    let extended = popup_styles(0, extended).1;
    if passive { extended | NO_ACTIVATE } else { extended }
}

#[cfg(target_os = "windows")]
const SUBCLASS_ID: usize = 0x57535052;

#[cfg(target_os = "windows")]
unsafe extern "system" fn guard_popup(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    passive: usize,
) -> LRESULT {
    // Native caption dragging can request non-client painting even without WS_CAPTION.
    // Keep Tao's activation handling, but tell DefWindowProc not to repaint the frame.
    if message == WM_NCPAINT {
        return LRESULT(0);
    }
    if message == WM_NCACTIVATE {
        return DefSubclassProc(hwnd, message, wparam, LPARAM(-1));
    }
    if message == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(guard_popup), id);
    }
    let result = DefSubclassProc(hwnd, message, wparam, lparam);
    // Tao can restore its cached styles on later focus/drag/window updates.
    // Filter the proposed styles after the other handlers, before Windows applies them.
    if message == WM_STYLECHANGING && lparam.0 != 0 {
        let styles = &mut *(lparam.0 as *mut STYLESTRUCT);
        match wparam.0 as i32 {
            index if index == GWL_STYLE.0 => styles.styleNew = guarded_style(styles.styleOld, styles.styleNew),
            index if index == GWL_EXSTYLE.0 => styles.styleNew = extended_style(styles.styleNew, passive != 0),
            _ => {}
        }
    }
    result
}

#[cfg(target_os = "windows")]
pub fn apply(window: &tauri::WebviewWindow) -> Result<(), String> {
    apply_as(window, false, false, false)
}

/// A floating window that only shows state and takes clicks, never the keyboard.
#[cfg(target_os = "windows")]
pub fn apply_passive(window: &tauri::WebviewWindow) -> Result<(), String> {
    apply_as(window, true, false, false)
}
/// Shows a passive floating window via SWP_SHOWWINDOW|SWP_NOACTIVATE so tao's
/// ShowWindow(SW_SHOW) never steals foreground focus from the target app.
#[cfg(target_os = "windows")]
pub fn show_passive(window: &tauri::WebviewWindow) -> Result<(), String> {
    apply_as(window, true, true, true)
}
/// Shows an interactive popup window without stealing foreground focus on open
/// and without clearing its existing Win32 `SetWindowRgn` hit region.
/// Used by `library`, which commits its blade hit region before showing so
/// transparent desktop areas stay click-through for drags and outside clicks.
#[cfg(target_os = "windows")]
pub fn show_preserving_region(window: &tauri::WebviewWindow) -> Result<(), String> {
    apply_as(window, false, true, false)
}
#[cfg(target_os = "windows")]
fn hide_passive_on_main(window: &tauri::WebviewWindow) -> Result<(), String> {
    let raw = window.hwnd().map_err(|e| e.to_string())?;
    let hwnd = HWND(raw.0);
    unsafe {
        let empty = CreateRectRgn(0, 0, 0, 0);
        if !empty.0.is_null() && SetWindowRgn(hwnd, Some(empty), false) == 0 {
            let _ = DeleteObject(empty.into());
        }
        let _ = ShowWindow(hwnd, SW_HIDE);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    let _ = window.hide();
    Ok(())
}
/// Synchronously hides a passive floating window on its owning thread and collapses
/// its Win32 hit region to 0x0 so an invisible HWND can never intercept clicks underneath.
#[cfg(target_os = "windows")]
pub fn hide_passive(window: &tauri::WebviewWindow) -> Result<(), String> {
    let window_copy = window.clone();
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    window
        .run_on_main_thread(move || {
            let _ = send.send(hide_passive_on_main(&window_copy));
        })
        .map_err(|e| e.to_string())?;
    receive.recv().map_err(|e| e.to_string())?
}
#[cfg(target_os = "macos")]
pub fn apply_passive(window: &tauri::WebviewWindow) -> Result<(), String> {
    apply(window)
}
#[cfg(not(windows))]
pub fn show_passive(window: &tauri::WebviewWindow) -> Result<(), String> {
    apply_passive(window)?;
    window.show().map_err(|e| e.to_string())
}
#[cfg(not(windows))]
pub fn show_preserving_region(window: &tauri::WebviewWindow) -> Result<(), String> {
    apply(window)?;
    window.show().map_err(|e| e.to_string())
}
#[cfg(target_os = "macos")]
pub fn hide_passive(window: &tauri::WebviewWindow) -> Result<(), String> {
    window.hide().map_err(|e| e.to_string())
}

#[cfg(target_os = "windows")]
fn apply_as(window: &tauri::WebviewWindow, passive: bool, show: bool, clear_region: bool) -> Result<(), String> {
    let window_copy = window.clone();
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    // Comctl32 subclass installation must run on the HWND's owning thread.
    window
        .run_on_main_thread(move || {
            let result = window_copy
                .hwnd()
                .map_err(|e| e.to_string())
                .and_then(|raw| apply_native(HWND(raw.0), passive, show, clear_region));
            let _ = send.send(result);
        })
        .map_err(|e| e.to_string())?;
    receive.recv().map_err(|e| e.to_string())?
}

#[cfg(target_os = "windows")]
fn apply_native(hwnd: HWND, passive: bool, show: bool, clear_region: bool) -> Result<(), String> {
    unsafe {
        if !SetWindowSubclass(hwnd, Some(guard_popup), SUBCLASS_ID, usize::from(passive)).as_bool() {
            return Err("Could not protect floating window styles".into());
        }
        let style = popup_styles(GetWindowLongPtrW(hwnd, GWL_STYLE) as u32, 0).0;
        let extended = extended_style(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32, passive);
        SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, extended as isize);
        // Disable non-client rendering and automatic Mica/Acrylic for this window only.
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
        let mut flags = SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED | SWP_NOACTIVATE;
        if show {
            if clear_region {
                // Clear any 0x0 hidden region so the window paints immediately before recorder_region snaps tightly.
                let _ = SetWindowRgn(hwnd, None, false);
            }
            flags |= SWP_SHOWWINDOW;
        }
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            flags,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[path = "macos/floating_window.rs"]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{apply, set_menu_bar_mode};
#[cfg(target_os = "linux")]
#[path = "linux/floating_window.rs"]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{apply, apply_passive, hide_passive, place_recorder};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn popup_removes_caption_and_taskbar_styles() {
        let (style, ex) = popup_styles(0x16cf0000, 0x00240300);
        assert_eq!(style & 0x00cf0000, 0);
        assert_ne!(style & 0x80000000, 0);
        assert_ne!(style & 0x10000000, 0);
        assert_eq!(ex & 0x00040300, 0);
        assert_ne!(ex & 0x80, 0);
        assert_ne!(ex & 0x00200000, 0);
        assert_eq!(popup_styles(0, 0).0 & 0x10000000, 0);
    }
    #[test]
    fn style_restores_never_change_visibility() {
        // A cached Tao style with WS_VISIBLE must not re-show a hidden window...
        assert_eq!(guarded_style(0x86000000, 0x16cf0000) & WS_VISIBLE_BIT, 0);
        // ...nor hide a shown one, while the popup contract still applies.
        let shown = guarded_style(0x96000000, 0x06cf0000);
        assert_ne!(shown & WS_VISIBLE_BIT, 0);
        assert_eq!(shown & 0x00cf0000, 0);
        assert_ne!(shown & 0x80000000, 0);
    }
    #[test]
    fn only_passive_windows_refuse_activation() {
        assert_eq!(extended_style(0x00240300, false) & NO_ACTIVATE, 0);
        assert_ne!(extended_style(0x00240300, true) & NO_ACTIVATE, 0);
        assert_eq!(extended_style(0x00240300, true) & !NO_ACTIVATE, popup_styles(0, 0x00240300).1);
    }
    #[test]
    #[cfg(target_os = "windows")]
    fn show_preserving_region_keeps_preinstalled_hit_region() {
        use windows::{
            core::w,
            Win32::{
                Foundation::RECT,
                Graphics::Gdi::{GetRgnBox, GetWindowRgn},
                System::LibraryLoader::GetModuleHandleW,
                UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP},
            },
        };
        unsafe {
            let instance = GetModuleHandleW(None).unwrap();
            let hwnd = CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                w!("WhisperaRegionTest"),
                WS_POPUP,
                0,
                0,
                400,
                400,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .unwrap();
            let region = CreateRectRgn(0, 0, 120, 300);
            assert_ne!(SetWindowRgn(hwnd, Some(region), false), 0);
            apply_native(hwnd, false, true, false).unwrap();
            let probe = CreateRectRgn(0, 0, 0, 0);
            let kind = GetWindowRgn(hwnd, probe);
            let mut box_rect = RECT::default();
            GetRgnBox(probe, &mut box_rect);
            let _ = DeleteObject(probe.into());
            let _ = DestroyWindow(hwnd);
            assert_ne!(kind.0, 0, "SetWindowRgn must stay installed when clear_region=false");
            assert_eq!((box_rect.left, box_rect.top, box_rect.right, box_rect.bottom), (0, 0, 120, 300));
        }
    }
}
