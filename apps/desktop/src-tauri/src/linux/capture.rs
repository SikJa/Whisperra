//! Desktop images, overlay windows and audio capture. Included by screen_capture.
//! Video needs no bridge: FFmpeg reads X11 directly (see `x11grab_input`).
use crate::linux::{portal, x11};
use crate::screen::{Rect, Region};
use gtk::prelude::*;
use tauri::Manager;
use std::{io::Read, process::{Child, Command, Stdio}, sync::{Arc, Mutex}, thread::JoinHandle, time::Instant};
use x11rb::protocol::xproto::{ConnectionExt, ImageFormat};

pub fn monitor_region(monitor: &tauri::Monitor) -> Result<Region, String> {
    Ok(Region { x: monitor.position().x, y: monitor.position().y, width: monitor.size().width, height: monitor.size().height })
}
pub fn bind(_window: &tauri::WebviewWindow, region: Region) -> Result<Region, String> { Ok(region) }

pub fn place(window: &tauri::WebviewWindow, region: Region, resize: bool) -> Result<(), String> {
    let error = |e: tauri::Error| e.to_string();
    // Window managers push ordinary windows out from under their panels, so a surface
    // covering a whole monitor has to be fullscreen to line up with the screen.
    let covers = resize && window.available_monitors().map_err(error)?.iter().any(|m| {
        (m.position().x, m.position().y, m.size().width, m.size().height) == (region.x, region.y, region.width, region.height)
    });
    if resize && !covers && window.is_fullscreen().map_err(error)? { window.set_fullscreen(false).map_err(error)?; }
    window.set_position(tauri::PhysicalPosition::new(region.x, region.y)).map_err(error)?;
    if resize { window.set_size(tauri::PhysicalSize::new(region.width, region.height)).map_err(error)?; }
    if covers { window.set_fullscreen(true).map_err(error)?; }
    Ok(())
}
/// Capture windows by layer, lowest first. X11 has no numbered levels, but every window
/// manager keeps a transient window above its parent, so each one hangs from the previous.
static LAYERS: Mutex<std::collections::BTreeSet<(i32, String)>> = Mutex::new(std::collections::BTreeSet::new());
fn stack(app: &tauri::AppHandle) {
    let Ok(mut layers) = LAYERS.lock() else { return };
    let mut below: Option<gtk::ApplicationWindow> = None;
    layers.retain(|(_, label)| {
        let Some(native) = app.get_webview_window(label).and_then(|w| w.gtk_window().ok()) else { return false };
        // Detach first: GTK does not check for cycles while the chain is rebuilt.
        native.set_transient_for(None::<&gtk::Window>);
        true
    });
    for (_, label) in layers.iter() {
        let Some(native) = app.get_webview_window(label).and_then(|w| w.gtk_window().ok()) else { continue };
        native.set_transient_for(below.as_ref());
        below = Some(native);
    }
}
/// A global shortcut carries no user event, so the desktop would only flag the selector as
/// wanting attention and Escape would go to the application behind it.
fn take_keyboard(native: &gtk::ApplicationWindow) {
    let Some(id) = x11::xid(native) else { return };
    if let Ok(display) = x11::display() { let _ = display.activate(id); }
}
/// Same action numbers as the macOS bridge. X11 cannot hide a window from captures (0, 4, 5).
pub fn window_action(window: &tauri::WebviewWindow, action: i32, rect: Option<Rect>) -> Result<(), String> {
    let target = window.clone();
    window.run_on_main_thread(move || {
        let Ok(native) = target.gtk_window() else { return };
        match (action, rect) {
            (1, _) => {
                if let Some(surface) = native.window() { surface.raise(); }
                if target.label().ends_with("-select-0") { take_keyboard(&native); }
            }
            (2, _) => native.input_shape_combine_region(None),
            (3, Some(rect)) => {
                let ring = |edge: f64| gtk::cairo::RectangleInt::new((rect.x - edge) as i32, (rect.y - edge) as i32,
                    (rect.width + edge * 2.).max(0.) as i32, (rect.height + edge * 2.).max(0.) as i32);
                let region = gtk::cairo::Region::create_rectangle(&ring(8.));
                let _ = region.subtract_rectangle(&ring(-8.));
                native.input_shape_combine_region(Some(&region));
            }
            (20..=34, _) => {
                native.set_keep_above(true);
                if let Ok(mut layers) = LAYERS.lock() { layers.insert((action, target.label().into())); }
                stack(target.app_handle());
            }
            _ => {}
        }
    }).map_err(|e| e.to_string())
}

/// BGRA pixels, top row first.
pub fn snapshot(region: Region, _ink: bool) -> Result<Vec<u8>, String> {
    let length = super::buffer_len(region.width, region.height)?;
    let display = x11::display()?;
    if x11::wayland() {
        let root = display.conn.get_geometry(display.root)
            .map_err(|e| { x11::reset_display(); e.to_string() })?
            .reply()
            .map_err(|e| {
                if matches!(e, x11rb::errors::ReplyError::ConnectionError(_)) { x11::reset_display(); }
                e.to_string()
            })?;
        return crop_desktop(portal::screenshot()?, (root.width as u32, root.height as u32), region);
    }
    let (x, y) = (i16::try_from(region.x), i16::try_from(region.y));
    let (width, height) = (u16::try_from(region.width), u16::try_from(region.height));
    let (Ok(x), Ok(y), Ok(width), Ok(height)) = (x, y, width, height) else { return Err("Área de captura inválida".into()) };
    let image = display.conn.get_image(ImageFormat::Z_PIXMAP, display.root, x, y, width, height, !0)
        .map_err(|e| { x11::reset_display(); e.to_string() })?
        .reply()
        .map_err(|e| {
            if matches!(e, x11rb::errors::ReplyError::ConnectionError(_)) { x11::reset_display(); }
            "El área de captura está fuera de la pantalla"
        })?;
    if image.data.len() != length { return Err("La pantalla usa una profundidad de color no admitida".into()); }
    Ok(image.data)
}
/// The portal image may have more pixels than XWayland's desktop on a scaled display.
fn crop_desktop(desktop: image::RgbaImage, root: (u32, u32), region: Region) -> Result<Vec<u8>, String> {
    let desktop = if desktop.dimensions() == root { desktop }
        else { image::imageops::resize(&desktop, root.0, root.1, image::imageops::FilterType::Triangle) };
    let (Ok(x), Ok(y)) = (u32::try_from(region.x), u32::try_from(region.y)) else { return Err("El área de captura está fuera de la pantalla".into()) };
    if x.checked_add(region.width).is_none_or(|v| v > root.0) || y.checked_add(region.height).is_none_or(|v| v > root.1) {
        return Err("El área de captura está fuera de la pantalla".into());
    }
    let mut pixels = image::imageops::crop_imm(&desktop, x, y, region.width, region.height).to_image().into_raw();
    for pixel in pixels.chunks_exact_mut(4) { pixel.swap(0, 2); }
    Ok(pixels)
}

/// Tells the user before the area selector opens; the shortcut has no window to show errors in.
pub fn require_video(app: &tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
    if !x11::wayland() { return Ok(()); }
    app.dialog().message(NO_VIDEO).title("Whispera").kind(MessageDialogKind::Info).show(|_| {});
    Err(NO_VIDEO.into())
}
const NO_VIDEO: &str = "Grabar video todavía no funciona en sesiones Wayland. Cerrá sesión y elegí «Ubuntu en Xorg» (X11) al entrar.";
/// FFmpeg input arguments for a live X11 region.
pub fn x11grab_input(x: i32, y: i32, width: u32, height: u32) -> Result<Vec<String>, String> {
    // shortcut: no video on Wayland, needs a ScreenCast portal + PipeWire source.
    if x11::wayland() {
        return Err(NO_VIDEO.into());
    }
    let display = std::env::var("DISPLAY").map_err(|_| "No hay una pantalla X11 disponible")?;
    Ok(["-f", "x11grab", "-framerate", "30", "-draw_mouse", "1", "-video_size", &format!("{width}x{height}"),
        "-i", &format!("{display}+{x},{y}")].map(String::from).to_vec())
}

type AudioCallback = Box<dyn Fn(Instant, Vec<i16>) + Send + Sync>;
/// 48 kHz stereo from the default microphone, or from what the default output plays.
pub struct AudioStream { child: Child, reader: Option<JoinHandle<()>>, error: Arc<Mutex<String>> }
impl AudioStream {
    pub fn new(system: bool, callback: AudioCallback) -> Result<Self, String> {
        let mut child = Command::new("parec")
            .args(["--raw", "--format=s16le", "--rate=48000", "--channels=2", "--latency-msec=20", "-d",
                if system { "@DEFAULT_MONITOR@" } else { "@DEFAULT_SOURCE@" }])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()
            .map_err(|e| format!("No se pudo abrir el audio con parec (paquete pulseaudio-utils): {e}"))?;
        let mut output = child.stdout.take().ok_or("No se pudo leer el audio")?;
        let error = Arc::new(Mutex::new(String::new()));
        let fault = error.clone();
        let reader = std::thread::spawn(move || {
            let mut buffer = [0u8; 3840]; // 20 ms
            while output.read_exact(&mut buffer).is_ok() {
                callback(Instant::now(), buffer.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect());
            }
            if let Ok(mut fault) = fault.lock() { *fault = "El dispositivo de audio se desconectó".into(); }
        });
        Ok(Self { child, reader: Some(reader), error })
    }
    pub fn error(&self) -> Result<(), String> {
        let error = self.error.lock().map_err(|_| "Audio ocupado")?;
        if error.is_empty() { Ok(()) } else { Err(error.clone()) }
    }
}
impl Drop for AudioStream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() { let _ = reader.join(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portal_images_are_cropped_to_bgra_and_bounds_are_checked() {
        let desktop = image::RgbaImage::from_fn(4, 2, |x, y| image::Rgba([x as u8, y as u8, 9, 255]));
        let region = Region { x: 1, y: 1, width: 2, height: 1 };
        assert_eq!(crop_desktop(desktop.clone(), (4, 2), region).unwrap(), [9, 1, 1, 255, 9, 1, 2, 255]);
        assert_eq!(crop_desktop(desktop.clone(), (2, 1), Region { x: 0, y: 0, width: 2, height: 1 }).unwrap().len(), 8);
        for region in [Region { x: -1, ..region }, Region { x: 3, ..region }, Region { height: 2, ..region }] {
            assert!(crop_desktop(desktop.clone(), (4, 2), region).is_err());
        }
    }
}
