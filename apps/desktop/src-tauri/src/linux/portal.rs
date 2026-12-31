//! XDG desktop portal: the only supported way to type into, or capture, other
//! applications on Wayland. The desktop asks the user for consent.
use std::{collections::HashMap, path::PathBuf, sync::{atomic::{AtomicU32, Ordering}, Mutex}, time::Duration};
use zbus::{blocking::{Connection, MessageIterator, Proxy}, zvariant::{OwnedObjectPath, OwnedValue, Value}, MatchRule};

const DESTINATION: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const REMOTE: &str = "org.freedesktop.portal.RemoteDesktop";
/// The user may take a while to read the consent dialog.
const TIMEOUT: Duration = Duration::from_secs(90);
type Options<'a> = HashMap<&'static str, Value<'a>>;

fn failed(error: impl std::fmt::Display) -> String { format!("El portal del escritorio no respondió: {error}") }
fn token() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!("whispera{}_{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}
/// zbus must not block a Tokio worker, and the wait needs a deadline: own thread.
fn off_runtime<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || { let _ = tx.send(work()); });
    rx.recv_timeout(TIMEOUT).map_err(|_| "No se respondió el permiso del escritorio a tiempo".to_string())?
}
/// Runs one portal request: subscribe to its Response, call, then wait for the answer.
fn request(conn: &Connection, interface: &str, method: &str, mut options: Options<'_>,
    call: impl FnOnce(&Proxy<'_>, &str, Options<'_>) -> zbus::Result<OwnedObjectPath>) -> Result<HashMap<String, OwnedValue>, String> {
    let handle = token();
    let sender = conn.unique_name().ok_or("Sin conexión D-Bus")?.trim_start_matches(':').replace('.', "_");
    let rule = MatchRule::builder().msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.portal.Request").and_then(|r| r.member("Response"))
        .and_then(|r| r.path(format!("{PATH}/request/{sender}/{handle}"))).map_err(failed)?.build();
    let mut responses = MessageIterator::for_match_rule(rule, conn, Some(4)).map_err(failed)?;
    options.insert("handle_token", handle.into());
    let proxy = Proxy::new(conn, DESTINATION, PATH, interface).map_err(failed)?;
    call(&proxy, method, options).map_err(failed)?;
    let message = responses.next().ok_or("El portal cerró la conexión")?.map_err(failed)?;
    let (code, results): (u32, HashMap<String, OwnedValue>) = message.body().deserialize().map_err(failed)?;
    if code == 0 { Ok(results) } else { Err("No se dio el permiso en la ventana del escritorio".into()) }
}
fn text(results: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    results.get(key).and_then(|v| v.downcast_ref::<&str>().ok()).map(str::to_owned)
}

struct Keyboard { conn: Connection, session: OwnedObjectPath }
static KEYBOARD: Mutex<Option<Keyboard>> = Mutex::new(None);

fn token_file() -> Option<PathBuf> { Some(crate::profile::data_directory().ok()?.join("remote-desktop-token")) }
fn save_token(value: &str) {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let Some(path) = token_file() else { return };
    let _ = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)
        .and_then(|mut file| file.write_all(value.as_bytes()));
}
fn open_keyboard() -> Result<Keyboard, String> {
    let conn = Connection::session().map_err(failed)?;
    let created = request(&conn, REMOTE, "CreateSession", HashMap::from([("session_handle_token", token().into())]),
        |proxy, method, options| proxy.call(method, &(options,)))?;
    let session = text(&created, "session_handle").ok_or("El portal no abrió la sesión de teclado")?;
    let session: OwnedObjectPath = zbus::zvariant::ObjectPath::try_from(session).map_err(failed)?.into();
    // Keyboard only; ask once and remember it until the user revokes it.
    let mut devices: Options = HashMap::from([("types", 1u32.into()), ("persist_mode", 2u32.into())]);
    if let Some(saved) = token_file().and_then(|path| std::fs::read_to_string(path).ok()) { devices.insert("restore_token", saved.into()); }
    request(&conn, REMOTE, "SelectDevices", devices, |proxy, method, options| proxy.call(method, &(&session, options)))?;
    let started = request(&conn, REMOTE, "Start", HashMap::new(), |proxy, method, options| proxy.call(method, &(&session, "", options)))?;
    if let Some(value) = text(&started, "restore_token") { save_token(&value); }
    Ok(Keyboard { conn, session })
}
/// Presses the keys in order and releases them in reverse, in the focused window.
pub fn chord(keysyms: &[u32]) -> Result<(), String> {
    let keys = keysyms.to_vec();
    off_runtime(move || {
        let mut slot = KEYBOARD.lock().map_err(|_| "Teclado del portal ocupado")?;
        let reused = slot.is_some();
        if slot.is_none() { *slot = Some(open_keyboard()?); }
        let mut result = press(slot.as_ref().unwrap(), &keys);
        if result.is_err() && reused {
            // The desktop closes the session when the user revokes it or the shell restarts.
            *slot = None;
            *slot = Some(open_keyboard()?);
            result = press(slot.as_ref().unwrap(), &keys);
        }
        if result.is_err() { *slot = None; }
        result
    })
}
fn press(keyboard: &Keyboard, keys: &[u32]) -> Result<(), String> {
    let proxy = Proxy::new(&keyboard.conn, DESTINATION, PATH, REMOTE).map_err(failed)?;
    let mut result = Ok(());
    for (key, state) in keys.iter().map(|k| (k, 1u32)).chain(keys.iter().rev().map(|k| (k, 0))) {
        // Keep releasing after a failure: a modifier must never stay pressed.
        let sent = proxy.call::<_, _, ()>("NotifyKeyboardKeysym", &(&keyboard.session, Options::new(), *key as i32, state)).map_err(failed);
        if result.is_ok() { result = sent; }
    }
    result
}

/// Whole desktop as an image. The portal writes a file, which is removed after reading.
pub fn screenshot() -> Result<image::RgbaImage, String> {
    static GATE: Mutex<()> = Mutex::new(());
    off_runtime(|| {
        let _guard = GATE.lock().map_err(|_| "Captura ocupada")?;
        let conn = Connection::session().map_err(failed)?;
        let results = request(&conn, "org.freedesktop.portal.Screenshot", "Screenshot", HashMap::from([("interactive", false.into())]),
            |proxy, method, options| proxy.call(method, &("", options)))?;
        let uri = text(&results, "uri").ok_or("El portal no devolvió la captura")?;
        let path = tauri::Url::parse(&uri).ok().and_then(|url| url.to_file_path().ok()).ok_or("Ruta de captura inválida")?;
        let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&path);
        Ok(image::load_from_memory(&bytes).map_err(|e| e.to_string())?.into_rgba8())
    })
}
