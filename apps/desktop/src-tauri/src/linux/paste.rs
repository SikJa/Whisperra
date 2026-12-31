//! Pastes with the keyboard: XTEST on X11, the RemoteDesktop portal on Wayland.
use crate::linux::{portal, x11};
use crate::dictation_options::PasteKeys;
use std::time::{Duration, Instant};

/// `window` is `None` for a native Wayland window, which has no identity we can read.
#[derive(Clone, Copy)]
pub struct Target { window: Option<u32>, pid: Option<u32> }

pub fn capture() -> Option<Target> {
    let display = x11::display().ok()?;
    let Some(window) = display.active_window() else {
        return x11::wayland().then_some(Target { window: None, pid: None });
    };
    let pid = display.pid(window);
    (pid != Some(std::process::id())).then_some(Target { window: Some(window), pid })
}
pub fn capture_for_edit() -> Option<Target> { capture() }

impl Target {
    pub fn process_name(&self) -> Option<String> {
        let path = std::fs::read_link(format!("/proc/{}/exe", self.pid?)).ok()?;
        Some(crate::app_identity::exe_name(path.to_str()?.trim_end_matches(" (deleted)")))
    }
    pub fn site(&self) -> Option<String> { None }
}
#[derive(Clone, Copy)]
pub struct PasteOptions { pub keys: PasteKeys, pub require_selection: bool, #[allow(dead_code)] pub measure: bool }
#[derive(Clone, Copy, Default)]
pub struct Delivered;

pub fn restore_and_paste(target: Target) -> Result<(), String> { paste(target, PasteKeys::CtrlV) }
pub fn deliver_text(target: Target, _expected: &str, options: PasteOptions) -> Result<Delivered, String> {
    if options.require_selection {
        return Err("Editar la selección por voz todavía no está disponible en Linux. El dictado sigue copiado.".into());
    }
    paste(target, options.keys).map(|_| Delivered)
}
pub fn send_enter_verified(_target: Target, _expected: &str, _delivered: Delivered) -> Result<(), String> {
    Err("Dictar y enviar todavía no verifica la entrega en Linux; el texto quedó pegado y no se envió Enter.".into())
}

fn chord(keys: PasteKeys) -> &'static [u32] {
    match keys {
        PasteKeys::CtrlV => &[x11::CONTROL, x11::V],
        PasteKeys::CtrlShiftV => &[x11::CONTROL, x11::SHIFT, x11::V],
        PasteKeys::ShiftInsert => &[x11::SHIFT, x11::INSERT],
    }
}
fn paste(target: Target, keys: PasteKeys) -> Result<(), String> {
    let display = x11::display()?;
    if !display.wait_modifiers_released(Duration::from_secs(2)) {
        return Err("Soltá las teclas del atajo para pegar. El contenido sigue copiado.".into());
    }
    if display.active_window() != target.window {
        // Never paste into a different window from the one dictated into.
        let window = target.window.ok_or("La ventana cambió. No se pegó en otra; el contenido sigue copiado.")?;
        display.activate(window)?;
        let deadline = Instant::now() + Duration::from_millis(800);
        while display.active_window() != Some(window) {
            if Instant::now() >= deadline {
                return Err("No se pudo volver a la ventana original. El contenido sigue copiado; no se pegó en otra.".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(60)); // let the toolkit focus its field
    }
    if x11::wayland() { portal::chord(chord(keys)) } else { display.chord(chord(keys)) }
        .map_err(|e| format!("{e}. El contenido sigue copiado: pegalo con Ctrl+V."))
}
