//! Shared X11 access. On Wayland the app itself runs through XWayland, the only way to
//! place floating windows, so this connection exists on both kinds of session.
use std::{sync::{Arc, Mutex}, time::{Duration, Instant}};
use x11rb::{connection::Connection, errors::{ConnectionError, ReplyError}, protocol::{xproto::*, xtest::ConnectionExt as _}, rust_connection::RustConnection};

pub const CONTROL: u32 = 0xffe3;
pub const SHIFT: u32 = 0xffe1;
pub const INSERT: u32 = 0xff63;
pub const V: u32 = 0x76;

pub struct Display { pub conn: RustConnection, pub root: Window }

static DISPLAY: Mutex<Option<Arc<Display>>> = Mutex::new(None);

pub fn wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var("XDG_SESSION_TYPE").is_ok_and(|v| v == "wayland")
}
pub fn display() -> Result<Arc<Display>, String> {
    let mut slot = DISPLAY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = slot.as_ref() {
        return Ok(Arc::clone(cached));
    }
    let (conn, screen) = x11rb::connect(None).map_err(|e| format!("No se pudo conectar con X11: {e}"))?;
    let root = conn.setup().roots[screen].root;
    let display = Arc::new(Display { conn, root });
    *slot = Some(Arc::clone(&display));
    Ok(display)
}
/// Drops the cached X11 connection so the next call reconnects (e.g. after XWayland restarts).
pub fn reset_display() {
    let mut slot = DISPLAY.lock().unwrap_or_else(|e| e.into_inner());
    *slot = None;
}
fn check_conn<T>(result: Result<T, ConnectionError>) -> Result<T, ConnectionError> {
    if result.is_err() { reset_display(); }
    result
}
fn check_reply<T>(result: Result<T, ReplyError>) -> Result<T, ReplyError> {
    if matches!(result, Err(ReplyError::ConnectionError(_))) { reset_display(); }
    result
}
/// `None` until the window is realized or when GDK is not using the X11 backend.
/// `gtk` links the X11 backend of GDK and GObject already.
pub fn xid(native: &gtk::ApplicationWindow) -> Option<Window> {
    use gtk::prelude::WidgetExt;
    unsafe extern "C" {
        fn gdk_x11_window_get_type() -> usize;
        fn g_type_check_instance_is_a(instance: *mut std::ffi::c_void, iface_type: usize) -> std::ffi::c_int;
        fn gdk_x11_window_get_xid(window: *mut std::ffi::c_void) -> std::ffi::c_ulong;
    }
    let surface = native.window()?;
    let ptr: *mut std::ffi::c_void =
        gtk::glib::translate::ToGlibPtr::<*mut gtk::gdk::ffi::GdkWindow>::to_glib_none(&surface).0.cast();
    let is_x11 = unsafe { g_type_check_instance_is_a(ptr, gdk_x11_window_get_type()) != 0 };
    if !is_x11 { return None; }
    let id = unsafe { gdk_x11_window_get_xid(ptr) } as Window;
    (id != 0).then_some(id)
}
impl Display {
    pub fn atom(&self, name: &str) -> Option<Atom> {
        Some(check_reply(check_conn(self.conn.intern_atom(false, name.as_bytes())).ok()?.reply()).ok()?.atom)
    }
    fn number(&self, window: Window, name: &str) -> Option<u32> {
        let reply = check_reply(check_conn(self.conn.get_property(false, window, self.atom(name)?, AtomEnum::ANY, 0, 1)).ok()?.reply()).ok()?;
        let value = reply.value32()?.next()?;
        (value != 0).then_some(value)
    }
    /// `None` on Wayland while a native Wayland window has the focus.
    pub fn active_window(&self) -> Option<Window> { self.number(self.root, "_NET_ACTIVE_WINDOW") }
    pub fn pid(&self, window: Window) -> Option<u32> { self.number(window, "_NET_WM_PID") }
    pub fn activate(&self, window: Window) -> Result<(), String> {
        let kind = self.atom("_NET_ACTIVE_WINDOW").ok_or("X11 no respondió")?;
        // Source 2 (pager): window managers honour it without focus-stealing prevention.
        let event = ClientMessageEvent::new(32, window, kind, [2u32, 0, 0, 0, 0]);
        check_conn(self.conn.send_event(false, self.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, event))
            .map_err(|e| e.to_string())?;
        check_conn(self.conn.flush()).map_err(|e| e.to_string())
    }
    pub fn button_down(&self) -> bool {
        check_conn(self.conn.query_pointer(self.root)).ok().and_then(|c| check_reply(c.reply()).ok())
            .is_some_and(|r| r.mask.contains(KeyButMask::BUTTON1))
    }
    pub fn wait_modifiers_released(&self, timeout: Duration) -> bool {
        let held = KeyButMask::SHIFT | KeyButMask::CONTROL | KeyButMask::MOD1 | KeyButMask::MOD4;
        let deadline = Instant::now() + timeout;
        loop {
            let Some(state) = check_conn(self.conn.query_pointer(self.root)).ok().and_then(|c| check_reply(c.reply()).ok()) else { return false };
            if !state.mask.intersects(held) { return true; }
            if Instant::now() >= deadline { return false; }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    fn keycode(&self, keysym: u32) -> Result<u8, String> {
        let setup = self.conn.setup();
        let count = setup.max_keycode - setup.min_keycode + 1;
        let map = check_reply(check_conn(self.conn.get_keyboard_mapping(setup.min_keycode, count)).map_err(|e| e.to_string())?.reply()).map_err(|e| e.to_string())?;
        map.keysyms.chunks(map.keysyms_per_keycode as usize).position(|keys| keys.contains(&keysym))
            .map(|index| setup.min_keycode + index as u8)
            .ok_or_else(|| "El teclado actual no tiene la tecla de pegar".into())
    }
    /// Presses the keys in order and releases them in reverse.
    pub fn chord(&self, keysyms: &[u32]) -> Result<(), String> {
        let codes = keysyms.iter().map(|&key| self.keycode(key)).collect::<Result<Vec<_>, _>>()?;
        let events = codes.iter().map(|&code| (KEY_PRESS_EVENT, code)).chain(codes.iter().rev().map(|&code| (KEY_RELEASE_EVENT, code)));
        for (kind, code) in events {
            check_conn(self.conn.xtest_fake_input(kind, code, 0, self.root, 0, 0, 0)).map_err(|e| e.to_string())?;
        }
        check_reply(self.conn.sync()).map_err(|e| e.to_string())
    }
}
trait Sync { fn sync(&self) -> Result<(), ReplyError>; }
impl Sync for RustConnection {
    fn sync(&self) -> Result<(), ReplyError> { self.get_input_focus()?.reply().map(|_| ()) }
}
