//! Clipboard history source with the interface of the macOS bridge.
use std::sync::Mutex;
use x11rb::{connection::Connection, protocol::{xfixes::{ConnectionExt as _, SelectionEventMask}, xproto::*, Event}, rust_connection::RustConnection, COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};

pub(crate) enum Content { Empty, Files(Vec<String>), Image(Vec<u8>), Text(String) }
pub(crate) struct Snapshot { pub sequence: u64, pub content: Content }

struct Watch { conn: RustConnection, window: Window, clipboard: Atom, hint: Atom, sequence: u64, hinted: Option<bool> }
static WATCH: Mutex<Option<Watch>> = Mutex::new(None);
static OWNER: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

impl Watch {
    fn new() -> Option<Self> {
        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots[screen].root;
        let window = conn.generate_id().ok()?;
        conn.create_window(COPY_DEPTH_FROM_PARENT, window, root, 0, 0, 1, 1, 0, WindowClass::INPUT_OUTPUT, 0, &CreateWindowAux::new()).ok()?;
        let atom = |name: &str| Some(conn.intern_atom(false, name.as_bytes()).ok()?.reply().ok()?.atom);
        let (clipboard, hint) = (atom("CLIPBOARD")?, atom("x-kde-passwordManagerHint")?);
        conn.xfixes_query_version(5, 0).ok()?.reply().ok()?;
        conn.xfixes_select_selection_input(window, clipboard, SelectionEventMask::SET_SELECTION_OWNER).ok()?.check().ok()?;
        Some(Self { conn, window, clipboard, hint, sequence: 1, hinted: None })
    }
    /// A round trip first: every change made before this call is already counted.
    fn pump(&mut self) -> Option<()> {
        self.conn.get_input_focus().ok()?.reply().ok()?;
        while let Some(event) = self.conn.poll_for_event().ok()? {
            match event {
                Event::XfixesSelectionNotify(_) => self.sequence += 1,
                Event::SelectionNotify(e) => self.hinted = Some(e.property != NONE),
                _ => {}
            }
        }
        Some(())
    }
    /// KeePassXC, Bitwarden and others mark copied passwords so histories skip them.
    fn is_password(&mut self) -> Option<bool> {
        self.hinted = None;
        self.conn.convert_selection(self.window, self.clipboard, self.hint, self.hint, CURRENT_TIME).ok()?;
        for _ in 0..25 {
            self.pump()?;
            if let Some(hinted) = self.hinted { return Some(hinted); }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Some(false)
    }
}
fn watch<T>(work: impl FnOnce(&mut Watch) -> Option<T>) -> Option<T> {
    let mut slot = WATCH.lock().ok()?;
    if slot.is_none() { *slot = Watch::new(); }
    let result = slot.as_mut().and_then(work);
    if result.is_none() { *slot = None; }
    result
}
pub(crate) fn sequence() -> Option<u64> { watch(|w| { w.pump()?; Some(w.sequence) }) }

fn read() -> Content {
    let Ok(mut board) = arboard::Clipboard::new() else { return Content::Empty };
    if let Ok(files) = board.get().file_list() {
        if !files.is_empty() { return Content::Files(files.into_iter().map(|p| p.to_string_lossy().into_owned()).collect()); }
    }
    if let Ok(text) = board.get_text() { return Content::Text(text); }
    let png = board.get_image().ok().and_then(|image| {
        let buffer = image::RgbaImage::from_raw(image.width as u32, image.height as u32, image.bytes.into_owned())?;
        let mut png = std::io::Cursor::new(Vec::new());
        buffer.write_to(&mut png, image::ImageFormat::Png).ok()?;
        Some(png.into_inner())
    });
    png.map_or(Content::Empty, Content::Image)
}
pub(crate) fn snapshot(previous: Option<u64>) -> Result<Snapshot, String> {
    let before = sequence().ok_or("No se pudo leer el portapapeles")?;
    let unchanged = previous == Some(before);
    let content = if unchanged || watch(|w| w.is_password()) == Some(true) { Content::Empty } else { read() };
    if sequence() != Some(before) { return Err("No se pudo leer una copia estable del portapapeles".into()); }
    Ok(Snapshot { sequence: before, content })
}
/// `None` means that the user changed the clipboard; it is not a successful write.
pub(crate) fn write_files(files: &[String], expected: Option<&[Vec<String>]>) -> Result<Option<u64>, String> {
    let mut owner = OWNER.lock().map_err(|_| "Portapapeles ocupado")?;
    if owner.is_none() { *owner = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?); }
    let board = owner.as_mut().unwrap();
    if let Some(expected) = expected {
        let current: Vec<String> = board.get().file_list().unwrap_or_default().into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
        if !expected.contains(&current) { return Ok(None); }
    }
    board.set().file_list(files).map_err(|_| "No se pudieron copiar los archivos al portapapeles")?;
    Ok(sequence())
}
