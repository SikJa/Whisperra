use super::HitRect;
use gtk::prelude::*;

fn on_window(window: &tauri::WebviewWindow, operation: impl FnOnce(&gtk::ApplicationWindow) + Send + 'static) -> Result<(), String> {
    if crate::lifecycle::on_main_thread() {
        return window.gtk_window().map(|native| operation(&native)).map_err(|e| e.to_string());
    }
    let copy = window.clone();
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    window.run_on_main_thread(move || {
        let _ = send.send(copy.gtk_window().map(|native| operation(&native)).map_err(|e| e.to_string()));
    }).map_err(|e| e.to_string())?;
    receive.recv_timeout(std::time::Duration::from_secs(2)).map_err(|_| "La ventana no respondió".to_string())?
}
fn float(native: &gtk::ApplicationWindow, passive: bool) {
    native.set_keep_above(true);
    native.set_skip_taskbar_hint(true);
    native.set_skip_pager_hint(true);
    // Passive windows never take the keyboard from the application being dictated into.
    native.set_accept_focus(!passive);
    native.set_focus_on_map(!passive);
}
pub fn apply(window: &tauri::WebviewWindow) -> Result<(), String> { on_window(window, |native| float(native, false)) }
pub fn apply_passive(window: &tauri::WebviewWindow) -> Result<(), String> { on_window(window, |native| float(native, true)) }
/// Window managers place a window again each time it is shown: keep where the user left it.
pub fn hide_passive(window: &tauri::WebviewWindow) -> Result<(), String> {
    on_window(window, |native| {
        let (x, y) = native.position();
        native.hide();
        native.move_(x, y);
    })
}
/// GTK reports no size before the first map, hence the constant from `prepare_recorder`.
/// Bottom centre of the main screen, clear of the application being dictated into.
pub fn place_recorder(window: &tauri::WebviewWindow) -> Result<(), String> {
    let error = |e: tauri::Error| e.to_string();
    let Some(monitor) = window.primary_monitor().map_err(error)? else { return Ok(()) };
    let (origin, screen, size) = (monitor.position(), monitor.size(), tauri::LogicalSize::new(520., 520.).to_physical::<u32>(monitor.scale_factor()));
    window.set_position(tauri::PhysicalPosition::new(
        origin.x + (screen.width as i32 - size.width as i32) / 2,
        origin.y + screen.height as i32 - size.height as i32,
    )).map_err(error)
}
pub fn click_through(window: &tauri::WebviewWindow, enabled: bool) -> tauri::Result<()> {
    let apply = move |native: &gtk::ApplicationWindow| {
        let nothing = gtk::cairo::Region::create();
        native.input_shape_combine_region(enabled.then_some(&nothing));
    };
    if crate::lifecycle::on_main_thread() {
        if let Ok(native) = window.gtk_window() { apply(&native); }
        return Ok(());
    }
    let copy = window.clone();
    window.run_on_main_thread(move || {
        if let Ok(native) = copy.gtk_window() { apply(&native); }
    })
}
/// Clicks outside the rectangles reach the window below. CSS pixels are GTK units.
pub(super) fn region(window: tauri::WebviewWindow, rects: Vec<HitRect>) -> Result<(), String> {
    on_window(&window, move |native| {
        let region = gtk::cairo::Region::create();
        for r in rects {
            let _ = region.union_rectangle(&gtk::cairo::RectangleInt::new(r.x.floor() as i32, r.y.floor() as i32, r.width.ceil() as i32, r.height.ceil() as i32));
        }
        native.input_shape_combine_region(Some(&region));
    })
}
