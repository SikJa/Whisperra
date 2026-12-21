#[path = "clipboard_secrets.rs"]
pub(crate) mod clipboard_secrets;

use crate::{paste, storage::Store};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        Condvar, Mutex, OnceLock,
    },
    time::Duration,
};
use tauri::{Emitter, Manager};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_global_shortcut::GlobalShortcutExt;
#[cfg(any(target_os = "macos", test))]
#[path = "macos/clipboard.rs"]
pub(crate) mod clipboard;
static GATE: Mutex<()> = Mutex::new(());
static INCOMING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static REVISION: AtomicU64 = AtomicU64::new(1);
static HOVER_ENABLED: AtomicBool = AtomicBool::new(false);
// 0 = left, 1 = right, 2 = top
static STICK_POSITION: AtomicU8 = AtomicU8::new(0);
static HOVER_WAKE_LOCK: Mutex<()> = Mutex::new(());
static HOVER_WAKE: Condvar = Condvar::new();
static LIBRARY_IMAGES_DIR: OnceLock<PathBuf> = OnceLock::new();
static ALLOWED_PREVIEWS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();

fn bump_revision() -> u64 {
    REVISION.fetch_add(1, Ordering::SeqCst) + 1
}
/// Card thumbnails finished in the background: the next snapshot must carry them.
pub(crate) fn thumbnails_ready(app: &tauri::AppHandle) {
    bump_revision();
    if app.state::<Library>().is_open_requested() {
        let _ = app.emit_to("library", "library-changed", ());
    }
}
fn current_revision() -> u64 {
    REVISION.load(Ordering::SeqCst)
}
fn stick_to_u8(value: Option<&str>) -> u8 {
    match value {
        Some("right") => 1,
        Some("top") => 2,
        _ => 0,
    }
}
fn u8_to_stick(value: u8) -> &'static str {
    match value {
        1 => "right",
        2 => "top",
        _ => "left",
    }
}
/// The panel opens only from its global shortcut (or the tray). Hover-to-open caused
/// accidental opens at the screen edge, so a stored `hoverActivation: true` from older
/// versions is ignored and the edge watcher stays asleep (0 CPU).
fn hover_activation(_config: &Value) -> bool {
    false
}
fn sync_cached_settings(config: &Value) {
    HOVER_ENABLED.store(hover_activation(config), Ordering::SeqCst);
    STICK_POSITION.store(stick_to_u8(config["stickPosition"].as_str()), Ordering::SeqCst);
    if let Ok(_guard) = HOVER_WAKE_LOCK.lock() {
        HOVER_WAKE.notify_all();
    }
}
fn migrate_hover_default(store: &Store) {
    let migrated: bool = store.get("library_hover_default_off_v1").unwrap_or(false);
    if !migrated {
        if let Ok(mut config) = settings(store) {
            if !config.is_object() {
                config = json!({});
            }
            config["hoverActivation"] = json!(false);
            let _ = store.put("library_settings", &config);
            bump_revision();
        }
        let _ = store.put("library_hover_default_off_v1", &true);
    }
}
fn allow_video_sources(app: &tauri::AppHandle, items: &[Value]) {
    let lock = ALLOWED_PREVIEWS.get_or_init(|| Mutex::new(HashSet::new()));
    let Ok(mut allowed) = lock.lock() else { return; };
    let scope = app.asset_protocol_scope();
    for item in items {
        for path in paths(&item["data"]) {
            if !crate::library_media::is_video(&path) || allowed.contains(&path) {
                continue;
            }
            if path.is_file() && scope.allow_file(&path).is_ok() {
                allowed.insert(path);
            }
        }
    }
}
pub fn enqueue(path: &Path) {
    if let Ok(mut queue) = INCOMING.lock() {
        if !queue.contains(&path.to_path_buf()) {
            queue.push(path.to_path_buf());
        }
        if queue.len() > 64 {
            queue.remove(0);
        }
    }
}
fn image_hash(rgba: &[u8], width: u32, height: u32) -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    rgba.hash(&mut hash);
    width.hash(&mut hash);
    height.hash(&mut hash);
    format!("{:x}", hash.finish())
}

#[derive(Default)]
pub struct Library {
    opening: Mutex<Option<std::time::Instant>>,
    target: Mutex<Option<paste::Target>>,
    sequence: Mutex<Option<u64>>,
    open_gen: AtomicU64,
    presented_gen: AtomicU64,
    explicit_open: AtomicBool,
    next_open_gen: AtomicU64,
    hide_gen: AtomicU64,
    #[cfg(windows)]
    pointer_was_down: AtomicBool,
}
impl Library {
    fn begin_open(&self, explicit: bool) -> u64 {
        self.hide_gen.fetch_add(1, Ordering::SeqCst);
        self.explicit_open.store(explicit, Ordering::SeqCst);
        let gen = self.next_open_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.open_gen.store(gen, Ordering::SeqCst);
        // The parked WebView may have hydrated the same rows without requesting thumbnails.
        bump_revision();
        #[cfg(windows)]
        self.pointer_was_down.store(any_mouse_button_down(), Ordering::SeqCst);
        gen
    }
    pub(crate) fn is_open_requested(&self) -> bool {
        self.open_gen.load(Ordering::SeqCst) != 0
    }
    fn clear_open(&self) -> u64 {
        self.presented_gen.store(0, Ordering::SeqCst);
        self.explicit_open.store(false, Ordering::SeqCst);
        self.open_gen.store(0, Ordering::SeqCst);
        self.hide_gen.fetch_add(1, Ordering::SeqCst) + 1
    }
}
fn clipboard_sequence() -> Option<u64> {
    #[cfg(windows)]
    { clipboard_win::seq_num().map(|n| u64::from(n.get())) }
    #[cfg(target_os = "macos")]
    { clipboard::sequence() }
}
/// A paste in flight needs the clipboard to itself: a second reader holding it open
/// makes the target application's own read fail. Collection resumes afterwards.
static HELD_UNTIL: Mutex<Option<std::time::Instant>> = Mutex::new(None);
pub(crate) fn hold_collection(duration: Duration) {
    if let Ok(mut held) = HELD_UNTIL.lock() {
        *held = Some(std::time::Instant::now() + duration);
    }
}
fn collection_held() -> Option<Duration> {
    let until = (*HELD_UNTIL.lock().ok()?)?;
    until.checked_duration_since(std::time::Instant::now()).filter(|left| !left.is_zero())
}
pub(crate) fn suppress_clipboard(app: &tauri::AppHandle) {
    // Never hold this mutex while dispatching AppKit work to the main thread.
    suppress_clipboard_sequence(app, clipboard_sequence());
}
pub(crate) fn suppress_clipboard_sequence(app: &tauri::AppHandle, value: Option<u64>) {
    if let Ok(mut sequence) = app.state::<Library>().sequence.lock() {
        *sequence = value;
    }
}
pub(crate) fn rows(store: &Store) -> Result<Vec<Value>, String> {
    store.get("library_items")
}
pub(crate) fn settings(store: &Store) -> Result<Value, String> {
    store.get("library_settings")
}
#[tauri::command]
pub fn library_preferences(app: tauri::AppHandle) -> Result<Value, String> {
    let mut config = settings(&app.state::<Store>())?;
    if !config.is_object() { config = json!({}); }
    config["toggleHotkey"] = json!(hotkey(&app));
    Ok(config)
}
pub fn hotkey(app: &tauri::AppHandle) -> String {
    settings(&app.state::<Store>())
        .ok()
        .and_then(|v| v["toggleHotkey"].as_str().map(String::from))
        .unwrap_or_else(|| "Alt+C".into())
}
fn update_settings(app: &tauri::AppHandle, patch: &Value) -> Result<Value, String> {
    validate_preferences(patch)?;
    let store = app.state::<Store>();
    let mut config = settings(&store)?;
    if !config.is_object() {
        config = json!({});
    }
    for (k, v) in patch.as_object().ok_or("Configuracion invalida")? {
        config[k] = v.clone();
    }
    if let Some(enabled) = patch["launchAtLogin"].as_bool() {
        crate::startup::set_enabled(enabled)?;
    }
    if let Some(key) = config["toggleHotkey"].as_str() {
        let parsed = crate::shortcuts::parse(key)?;
        let old = hotkey(app);
        if key != old {
            if crate::is_configured_hotkey(app, parsed)
                || (!crate::shortcuts::is_hook_managed(parsed)
                    && app.global_shortcut().is_registered(parsed))
            {
                return Err("Ese atajo ya esta en uso".into());
            }
            crate::shortcuts::register_key(app, parsed)?;
            if let Err(e) = store.put("library_settings", &config) {
                let _ = crate::shortcuts::unregister_key(app, parsed);
                return Err(e);
            }
            if let Ok(old) = crate::shortcuts::parse(&old) {
                let _ = crate::shortcuts::unregister_key(app, old);
            }
            let _ = crate::sync_hotkeys(app);
            sync_cached_settings(&config);
            bump_revision();
            let _ = app.emit("library-changed", ());
            return Ok(config);
        }
    }
    store.put("library_settings", &config)?;
    sync_cached_settings(&config);
    bump_revision();
    let _ = app.emit("library-changed", ());
    Ok(config)
}
fn validate_preferences(patch: &Value) -> Result<(), String> {
    let object=patch.as_object().ok_or("Configuracion invalida")?;
    if let Some(color)=object.get("backgroundColor") {
        if !color.as_str().is_some_and(|value|value.len()==7 && value.starts_with('#') && value.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)) {
            return Err("Color de fondo invalido".into());
        }
    }
    for name in ["captureGlobal","incognito","clearUnpinnedOnRestart","transcribeVideo","videoTranscriptAttachment","hoverActivation","censorSecrets","skipSecrets"] {
        if object.get(name).is_some_and(|v|!v.is_boolean()) { return Err(format!("Opcion invalida: {name}")); }
    }
    for (name,min,max) in [("historyLimit",10,1000),("autoDeleteHours",0,8760)] {
        if let Some(value)=object.get(name) { if !value.as_u64().is_some_and(|v|v>=min && v<=max) { return Err(format!("{name} debe estar entre {min} y {max}")); } }
    }
    Ok(())
}
fn asset_paths(items: &[Value]) -> HashSet<PathBuf> {
    items.iter().flat_map(|item| paths(&item["data"])).collect()
}

fn managed_image(path: &Path, directory: &Path) -> bool {
    path.parent() == Some(directory)
        && path.extension().is_some_and(|extension| extension == "png")
        && path.file_stem().and_then(|stem| stem.to_str()).is_some_and(|stem| {
            uuid::Uuid::parse_str(stem).is_ok()
                || (!stem.is_empty() && stem.len() <= 16 && stem.bytes().all(|b| b.is_ascii_hexdigit()))
        })
}

fn remove_retired_assets(store: &Store, previous: HashSet<PathBuf>, items: &[Value]) {
    let live = asset_paths(items);
    for path in previous.difference(&live) {
        let owned = LIBRARY_IMAGES_DIR.get().is_some_and(|directory| {
            managed_image(path, directory) && is_managed_directory(directory)
        });
        crate::library_media::remove_source_preview(path);
        if !owned || !fs::symlink_metadata(path).is_ok_and(|m| is_plain_file(&m)) {
            continue;
        }
        if let Err(error) = fs::remove_file(path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                let _ = store.event(&format!("Portapapeles: no se pudo eliminar una imagen retirada: {error}"));
            }
        }
    }
}

fn save(store: &Store, items: Vec<Value>) -> Result<Vec<Value>, String> {
    retain_and_save(store, rows(store)?, items, &settings(store)?)
}
fn retain_and_save(store: &Store, previous: Vec<Value>, mut items: Vec<Value>, config: &Value) -> Result<Vec<Value>, String> {
    retain_items(&mut items, config);
    if previous != items {
        store.put("library_items", &items)?;
        bump_revision();
        crate::library_media::sync_authorized(&items);
        remove_retired_assets(store, asset_paths(&previous), &items);
    }
    Ok(items)
}
/// Expiry window in hours (0 keeps everything) and the library entries still alive,
/// serialized so screen retention can tell which capture sessions are in use.
pub(crate) fn screen_retention(store: &Store) -> Result<(i64, Vec<String>), String> {
    let config = settings(store)?;
    let mut items = rows(store)?;
    retain_items(&mut items, &config);
    let hours = config["autoDeleteHours"].as_i64().unwrap_or(48).clamp(0, 8760);
    Ok((hours, items.iter().map(Value::to_string).collect()))
}
fn retain_items(items: &mut Vec<Value>, config: &Value) {
    let limit = config["historyLimit"]
        .as_u64()
        .unwrap_or(250)
        .clamp(10, 1000) as usize;
    let hours = config["autoDeleteHours"]
        .as_i64()
        .unwrap_or(48)
        .clamp(0, 8760);
    let cutoff = chrono::Utc::now().timestamp_millis() - hours * 3_600_000;
    let mut count = 0;
    items.retain(|i| {
        if i["data"]["processing"].is_object() { return true; }
        if i["pinned"].as_bool().unwrap_or(false) {
            return true;
        }
        if hours != 0 && i["capturedAt"].as_i64().unwrap_or(0) < cutoff {
            return false;
        }
        count += 1;
        count <= limit
    });
}
/// Moves a used item to the top and refreshes its retention, as a repeated copy does.
fn promote(items: &mut Vec<Value>, index: usize, now: i64) {
    if index >= items.len() {
        return;
    }
    let mut item = items.remove(index);
    item["capturedAt"] = json!(now);
    item["hitCount"] = json!(item["hitCount"].as_u64().unwrap_or(0).saturating_add(1));
    items.insert(0, item);
}
fn add(store: &Store, data: Value) -> Result<(), String> {
    add_with_sensitivity(store, data, false, None)
}
fn add_with_sensitivity(
    store: &Store,
    data: Value,
    sensitive: bool,
    secret_label: Option<&str>,
) -> Result<(), String> {
    let mut items = rows(store)?;
    if let Some(index) = items.iter().position(|i| {
        i["data"] == data
            || (data["fingerprint"].is_string()
                && i["data"]["fingerprint"] == data["fingerprint"])
    }) {
        // A repeated copy is a new use, not a new identity. Refresh retention and ordering.
        let mut item = items.remove(index);
        item["data"] = data;
        item["capturedAt"] = json!(chrono::Utc::now().timestamp_millis());
        item["hitCount"] = json!(item["hitCount"].as_u64().unwrap_or(0).saturating_add(1));
        if sensitive {
            item["sensitive"] = json!(true);
            if let Some(label) = secret_label {
                item["secretLabel"] = json!(label);
            }
        }
        items.insert(0, item);
        save(store, items)?;
        return Ok(());
    }
    let mut entry = json!({
        "id": uuid::Uuid::new_v4().to_string(),
        "data": data,
        "capturedAt": chrono::Utc::now().timestamp_millis(),
        "hitCount": 1,
        "pinned": false
    });
    if sensitive {
        entry["sensitive"] = json!(true);
        if let Some(label) = secret_label {
            entry["secretLabel"] = json!(label);
        }
    }
    items.insert(0, entry);
    save(store, items)?;
    Ok(())
}
fn is_image_ext(ext: &str) -> bool {
    crate::library_media::image_mime(ext).is_some()
}
fn files_data(paths: &[String]) -> Value {
    let entries: Vec<Value> = paths.iter().map(|p| {
        let path = Path::new(p);
        let ext = path.extension().unwrap_or_default().to_string_lossy().into_owned();
        let is_image = is_image_ext(&ext);
        json!({
            "name": path.file_name().unwrap_or_default().to_string_lossy(),
            "ext": ext,
            "size": fs::metadata(path).map(|m| m.len()).unwrap_or(0),
            "isImage": is_image
        })
    }).collect();
    json!({"kind":"files","paths":paths,"entries":entries})
}
pub(crate) fn processing_video(store: &Store, directory: &Path, seconds: f64) -> Result<(), String> {
    let _guard = GATE.lock().map_err(|_| "Biblioteca ocupada")?;
    if settings(store)?["incognito"].as_bool().unwrap_or(false) { return Ok(()); }
    let id = directory.file_name().and_then(|n| n.to_str()).ok_or("Sesion de video invalida")?;
    let mut items = rows(store)?;
    if items.iter().any(|i| i["id"] == id) { return Ok(()); }
    items.insert(0, json!({"id":id,"capturedAt":chrono::Utc::now().timestamp_millis(),"hitCount":1,"pinned":false,
        "data":{"kind":"files","paths":[directory.join("video-pending.mp4").to_string_lossy()],
        "entries":[{"name":"Video de Whispera","ext":"mp4","size":0,"isImage":false}],
        "processing":{"status":"processing","seconds":seconds,"directory":directory.to_string_lossy()}}}));
    save(store, items)?;
    Ok(())
}
pub(crate) fn finish_processing_video(store: &Store, directory: &Path, path: Option<&Path>, error: &str) -> Result<(), String> {
    let _guard = GATE.lock().map_err(|_| "Biblioteca ocupada")?;
    let id = directory.file_name().and_then(|n| n.to_str()).ok_or("Sesion de video invalida")?;
    let mut items = rows(store)?;
    // A deleted or incognito card must not be resurrected by a late worker.
    if let Some(item) = items.iter_mut().find(|i| i["id"] == id && i["data"]["processing"].is_object()) {
        if let Some(path) = path { item["data"] = files_data(&[path.to_string_lossy().into_owned()]); item["capturedAt"] = json!(chrono::Utc::now().timestamp_millis()); }
        else { item["data"]["processing"]["status"] = json!("error"); item["data"]["processing"]["error"] = json!(error); }
        if path.is_some() {
            let data = item["data"].clone();
            let pinned = items.iter().any(|i| i["data"] == data && i["pinned"] == true);
            items.retain(|i| i["id"] == id || i["data"] != data);
            if pinned { if let Some(item) = items.iter_mut().find(|i| i["id"] == id) { item["pinned"] = json!(true); } }
        }
        save(store, items)?;
    }
    Ok(())
}
fn recover_processing_videos(store: &Store) -> Result<(), String> {
    let _guard = GATE.lock().map_err(|_| "Biblioteca ocupada")?;
    let mut items = rows(store)?;
    for item in &mut items {
        if item["data"]["processing"]["status"] == "processing" {
            item["data"]["processing"]["status"] = json!("error");
            item["data"]["processing"]["error"] = json!("El procesamiento se interrumpio al cerrar Whispera. Los originales siguen en la carpeta de recuperacion.");
        }
    }
    save(store, items)?;
    Ok(())
}
pub fn remember_file(store: &Store, path: &Path) -> Result<(), String> {
    let _guard = GATE.lock().map_err(|_| "Biblioteca ocupada")?;
    remember_file_unlocked(store, path)
}
fn remember_file_unlocked(store: &Store, path: &Path) -> Result<(), String> {
    if settings(store)?["incognito"].as_bool().unwrap_or(false) {
        return Ok(());
    }
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
    {
        if let Ok(bytes) = fs::read(path) {
            if let Ok(image) = image::load_from_memory(&bytes) {
                let fingerprint =
                    image_hash(image.to_rgba8().as_raw(), image.width(), image.height());
                return add(
                    store,
                    json!({"kind":"image","imageId":path.to_string_lossy(),"fingerprint":fingerprint,"width":image.width(),"height":image.height(),"bytes":bytes.len(),"ext":"png","source":"screenshot"}),
                );
            }
        }
    }
    add(store, files_data(&[path.to_string_lossy().into_owned()]))
}
fn payload(store: &Store) -> Result<Value, String> {
    let items = save(store, rows(store)?)?;
    Ok(
        json!({"items":items,"settings":settings(store)?,"version":env!("CARGO_PKG_VERSION"),"isStoreBuild":false}),
    )
}
fn image_data(app: &tauri::AppHandle, image: tauri::image::Image<'_>) -> Result<Value, String> {
    if image.width() as u64 * image.height() as u64 > 40_000_000 {
        return Err("Imagen demasiado grande".into());
    }
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("library-images");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let rgba = image.rgba();
    let fingerprint = image_hash(rgba, image.width(), image.height());
    // A new clipboard entry gets a fresh path. Existing stacks can share a copy.
    let entries = rows(&app.state::<Store>())?;
    let path = entries.iter().flat_map(|item| {
        let data = &item["data"];
        if let Some(images) = data["images"].as_array() { images.iter().collect::<Vec<_>>() }
        else { vec![data] }
    }).find_map(|data| {
        let path = PathBuf::from(data["imageId"].as_str()?);
        (data["fingerprint"].as_str() == Some(fingerprint.as_str())
            && managed_image(&path, &dir) && path.is_file()).then_some(path)
    }).unwrap_or_else(|| dir.join(format!("{}.png", uuid::Uuid::new_v4())));
    if !path.exists() {
        let bitmap = image::RgbaImage::from_raw(image.width(), image.height(), rgba.to_vec())
            .ok_or("Imagen no valida")?;
        bitmap.save(&path).map_err(|e| e.to_string())?;
    }
    Ok(
        json!({"kind":"image","imageId":path.to_string_lossy(),"fingerprint":fingerprint,"width":image.width(),"height":image.height(),"bytes":fs::metadata(&path).map(|m|m.len()).unwrap_or(0),"ext":"png","source":"image"}),
    )
}
#[cfg(windows)]
fn clipboard_excluded_by_app() -> bool {
    // Both markers mean "clipboard history tools must not record this" (password
    // managers, remote desktop clients, clipboard viewers).
    if ["ExcludeClipboardContentFromMonitorProcessing", "Clipboard Viewer Ignore"].iter().any(|name| {
        clipboard_win::register_format(name).is_some_and(|format| clipboard_win::is_format_avail(format.get()))
    }) {
        return true;
    }
    // Password managers and private browsers also set `CanIncludeInClipboardHistory` = 0 (DWORD).
    if let Some(format) = clipboard_win::register_format("CanIncludeInClipboardHistory") {
        if clipboard_win::is_format_avail(format.get()) {
            if let Ok(buf) = clipboard_win::get_clipboard::<Vec<u8>, _>(
                clipboard_win::formats::RawData(format.get()),
            ) {
                if buf.len() >= 4 && u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) == 0 {
                    return true;
                }
            }
        }
    }
    false
}
#[cfg(windows)]
fn collect(app: &tauri::AppHandle) -> Result<(), String> {
    let state = app.state::<Library>();
    let _guard = GATE.lock().map_err(|_| "Biblioteca ocupada")?;
    let store = app.state::<Store>();
    let sequence = clipboard_sequence();
    if sequence == *state.sequence.lock().map_err(|_| "Biblioteca ocupada")? {
        return Ok(());
    }
    if clipboard_excluded_by_app() {
        *state.sequence.lock().map_err(|_| "Biblioteca ocupada")? = sequence;
        return Ok(());
    }
    let config = settings(&store).unwrap_or(Value::Null);
    let censor_secrets = config["censorSecrets"].as_bool().unwrap_or(true);
    let skip_secrets = config["skipSecrets"].as_bool().unwrap_or(false);
    let mut changed = false;
    let paths: Result<Vec<String>, _> =
        clipboard_win::get_clipboard(clipboard_win::formats::FileList);
    if let Ok(paths) = paths {
        let paths: Vec<_> = paths
            .into_iter()
            .filter(|p| Path::new(p).is_file())
            .take(10)
            .collect();
        if !paths.is_empty() {
            add(&store, files_data(&paths))?;
            changed = true;
        }
    } else if let Ok(image) = app.clipboard().read_image() {
        add(&store, image_data(app, image)?)?;
        changed = true;
    } else if let Ok(text) = app.clipboard().read_text() {
        if !text.is_empty() && text.len() <= 262144 {
            let detected = clipboard_secrets::detect(&text);
            if detected.is_some() && skip_secrets {
                // User chose not to record detected credentials at all.
            } else {
                let is_url = text.starts_with("https://") || text.starts_with("http://");
                let sensitive = detected.is_some() && censor_secrets;
                let label = detected.map(clipboard_secrets::SecretKind::label_es);
                add_with_sensitivity(
                    &store,
                    json!({"kind":"text","text":text,"isUrl":is_url}),
                    sensitive,
                    label,
                )?;
                changed = true;
            }
        }
    } else {
        // Cut/Copy owners can still hold OpenClipboard during the notification.
        // Do not acknowledge the sequence until its content was readable.
        return Err("El portapapeles todavia esta ocupado".into());
    }
    *state.sequence.lock().map_err(|_| "Biblioteca ocupada")? = sequence;
    if changed {
        let _ = app.emit("library-changed", ());
    }
    Ok(())
}
#[cfg(target_os = "macos")]
fn collect(app: &tauri::AppHandle) -> Result<(), String> {
    let state = app.state::<Library>();
    let previous = *state.sequence.lock().map_err(|_| "Biblioteca ocupada")?;
    // AppKit runs before taking the history gate. A synchronous UI command must
    // never wait for a worker that is itself waiting for the main queue.
    let snapshot = clipboard::snapshot(previous)?;
    let _guard = GATE.lock().map_err(|_| "Biblioteca ocupada")?;
    if !clipboard::snapshot_is_current(previous, *state.sequence.lock().map_err(|_| "Biblioteca ocupada")?, snapshot.sequence) {
        return Ok(());
    }
    let store = app.state::<Store>();
    let mut changed = false;
    if !settings(&store)?["incognito"].as_bool().unwrap_or(false) {
        match snapshot.content {
            clipboard::Content::Files(paths) => {
                let paths: Vec<_> = paths.into_iter().filter(|p| Path::new(p).is_file()).take(10).collect();
                if !paths.is_empty() { add(&store, files_data(&paths))?; changed = true; }
            }
            clipboard::Content::Image(bytes) => {
                let image = tauri::image::Image::from_bytes(&bytes).map_err(|e| e.to_string())?;
                add(&store, image_data(app, image)?)?;
                changed = true;
            }
            clipboard::Content::Text(text) => {
                if let Some(data) = clipboard::history_text(&text) { add(&store, data)?; changed = true; }
            }
            clipboard::Content::Empty => {}
        }
    }
    let mut current = state.sequence.lock().map_err(|_| "Biblioteca ocupada")?;
    if *current == previous { *current = Some(snapshot.sequence); }
    drop(current);
    if changed { let _ = app.emit("library-changed", ()); }
    Ok(())
}
pub(crate) fn is_managed_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| {
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return false;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            metadata.file_attributes() & 0x400 == 0
        }
        #[cfg(not(windows))]
        { true }
    })
}

fn is_plain_file(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.is_file() && metadata.file_attributes() & 0x400 == 0
    }
    #[cfg(not(windows))]
    { metadata.is_file() && !metadata.file_type().is_symlink() }
}
fn reveal_file(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe").arg(format!("/select,{}", path.display()))
            .spawn().map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("/usr/bin/open").arg("-R").arg(path)
            .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null()).status().map_err(|e| e.to_string())?;
        if !status.success() { return Err("No se pudo mostrar el archivo en Finder".into()); }
    }
    Ok(())
}
pub fn start(app: &tauri::AppHandle) {
    let store = app.state::<Store>();
    if settings(&store).unwrap_or(Value::Null).is_null() {
        let _ = store.put("library_settings", &json!({"captureGlobal":true,"autoDeleteHours":48,"historyLimit":250,"incognito":false,"hoverActivation":false,"toggleHotkey":"Alt+C"}));
    }
    migrate_hover_default(&store);
    if let Ok(config) = settings(&store) {
        sync_cached_settings(&config);
    }
    if let Ok(root) = app.path().app_data_dir() {
        let dir = root.join("library-images");
        let _ = fs::create_dir_all(&dir);
        let _ = LIBRARY_IMAGES_DIR.set(dir);
    }
    crate::library_media::initialize_cache(app);
    let _ = recover_processing_videos(&store);
    if let Ok(items) = rows(&store) {
        crate::library_media::sync_authorized(&items);
    }
    if settings(&store)
        .ok()
        .is_some_and(|c| c["clearUnpinnedOnRestart"] == true)
    {
        if let Ok(_guard) = GATE.lock() {
            if let Ok(mut items) = rows(&store) {
                items.retain(|i| i["pinned"] == true || i["data"]["processing"].is_object());
                let _ = save(&store, items);
            }
        }
    }
    #[cfg(windows)]
    let clipboard_events = Some(crate::clipboard_events::subscribe_native());
    #[cfg(windows)]
    watch_edge(app.clone());
    // Do NOT prewarm a full-monitor transparent WebView2 at startup: it alone allocates
    // ~100-150 MB of Chromium renderer + GPU buffers even if the user never opens the shelf.
    // The shelf builds on demand on first toggle and tears down after inactivity.
    let app = app.clone();
    std::thread::spawn(move || {
        let mut maintenance=std::time::Instant::now()-Duration::from_secs(3600);
        loop {
            #[cfg(windows)]
            let event_woke = if let Some(events)=&clipboard_events {
                // WM_CLIPBOARDUPDATE wakes us immediately on clipboard changes; a 5 s fallback
                // drains queued files and runs hourly maintenance without reading SQLite while idle.
                events.recv_timeout(Duration::from_secs(5)).is_ok()
            } else {
                std::thread::sleep(Duration::from_millis(750));
                true
            };
            #[cfg(not(windows))]
            let event_woke = {
                std::thread::sleep(Duration::from_millis(750));
                true
            };
            if maintenance.elapsed()>=Duration::from_secs(3600) {
                maintenance=std::time::Instant::now();
                if let Ok(_guard) = GATE.lock() {
                    let store = app.state::<Store>();
                    if let Ok(items) = rows(&store).and_then(|items| save(&store, items)) {
                        crate::library_media::prune_previews(&items);
                        if let Ok(root) = app.path().app_data_dir() {
                            let directory = root.join("library-images");
                            let used: Vec<_> =
                                items.iter().flat_map(|i| paths(&i["data"])).collect();
                            if let Some(entries) = is_managed_directory(&directory).then(|| fs::read_dir(&directory).ok()).flatten() {
                                for entry in entries.flatten() {
                                    let path = entry.path();
                                    if managed_image(&path, &directory)
                                        && !used.contains(&path)
                                        && fs::symlink_metadata(&path).is_ok_and(|m| is_plain_file(&m))
                                    {
                                        let _ = fs::remove_file(path);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let pending = INCOMING
                .lock()
                .map(|mut q| std::mem::take(&mut *q))
                .unwrap_or_default();
            let seq_changed = {
                let seq = clipboard_sequence();
                seq.is_none() || app.state::<Library>().sequence.lock().ok().is_none_or(|cur| *cur != seq)
            };
            if !event_woke && pending.is_empty() && !seq_changed {
                continue;
            }
            let config = settings(&app.state::<Store>()).unwrap_or(Value::Null);
            if !pending.is_empty() && !config["incognito"].as_bool().unwrap_or(false) {
                if let Ok(_guard) = GATE.lock() {
                    let store = app.state::<Store>();
                    for path in pending {
                        if path.is_file() {
                            let _ = remember_file_unlocked(&store, &path);
                        }
                    }
                }
                let _ = app.emit("library-changed", ());
            }
            if seq_changed
                && config["captureGlobal"].as_bool().unwrap_or(false)
                && !config["incognito"].as_bool().unwrap_or(false)
            {
                while let Some(left) = collection_held() {
                    std::thread::sleep(left.min(Duration::from_millis(50)));
                }
                for attempt in 0..4 {
                    if collect(&app).is_ok(){break;}
                    std::thread::sleep(Duration::from_millis(15*(attempt+1)));
                }
            }
        }
    });
}
fn state_snapshot(store: &Store, revision: Option<&str>, startup: bool) -> Result<Value, String> {
        let mut items = rows(store)?;
        let config = settings(store)?;
        let previous_len = items.len();
        retain_items(&mut items, &config);
        // Retention only removes entries; unchanged length means identical content.
        if items.len() != previous_len { store.put("library_items", &items)?; }
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        serde_json::to_string(&(&items, &config, startup))
            .map_err(|e| e.to_string())?
            .hash(&mut hash);
        let current = format!("{:x}", hash.finish());
        if revision == Some(&current) {
            return Ok(json!({"unchanged":true}));
        }
        let mut result = json!({"items":items,"settings":config,"version":env!("CARGO_PKG_VERSION"),"isStoreBuild":false});
        result["revision"] = json!(current);
        Ok(result)
}
#[tauri::command]
pub async fn library_state(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    revision: Option<String>,
) -> Result<Value, String> {
    require_library_view(&window)?;
    let startup = crate::startup::cached_enabled()?;
    let fast_rev = format!("r{}-{}", current_revision(), usize::from(startup));
    if revision.as_deref() == Some(fast_rev.as_str()) {
        return Ok(json!({"unchanged": true}));
    }
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = GATE.lock().map_err(|_| "Biblioteca ocupada")?;
        let rev_after = format!("r{}-{}", current_revision(), usize::from(startup));
        if revision.as_deref() == Some(rev_after.as_str()) {
            return Ok(json!({"unchanged": true}));
        }
        let store = app.state::<Store>();
        let mut items = rows(&store)?;
        let mut config = settings(&store)?;
        let previous_len = items.len();
        let previous_paths = asset_paths(&items);
        retain_items(&mut items, &config);
        if items.len() != previous_len {
            store.put("library_items", &items)?;
            bump_revision();
            crate::library_media::sync_authorized(&items);
            remove_retired_assets(&store, previous_paths, &items);
        }
        let final_rev = format!("r{}-{}", current_revision(), usize::from(startup));
        allow_video_sources(&app, &items);
        let open_requested = window.label() == "library" && app.state::<Library>().is_open_requested();
        if open_requested || window.label() == "main" {
            crate::library_media::attach_thumbnails(&app, &mut items);
        }
        if !config.is_object() {
            config = json!({});
        }
        config["launchAtLogin"] = json!(startup);
        Ok(json!({
            "items": items,
            "settings": config,
            "version": env!("CARGO_PKG_VERSION"),
            "isStoreBuild": false,
            "openRequested": open_requested,
            "revision": final_rev
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn library_collect(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || collect(&app))
        .await
        .map_err(|e| e.to_string())?
}
pub(crate) fn paths(data: &Value) -> Vec<PathBuf> {
    if data["kind"] == "image" {
        data["imageId"]
            .as_str()
            .map(PathBuf::from)
            .into_iter()
            .collect()
    } else if data["kind"] == "image-collection" {
        data["images"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| i["imageId"].as_str().map(PathBuf::from))
            .collect()
    } else {
        data["paths"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| i.as_str().map(PathBuf::from))
            .collect()
    }
}
fn selected(data: &Value, request: &Value) -> Result<Value, String> {
    if let Some(image_id) = request["imageId"].as_str() {
        let mut image = data["images"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|i| i["imageId"].as_str() == Some(image_id))
            .cloned()
            .ok_or("Imagen inexistente")?;
        image["kind"] = json!("image");
        return Ok(image);
    }
    if let Some(requested) = request["paths"].as_array() {
        let allowed = paths(data);
        let selected: Vec<String> = requested
            .iter()
            .filter_map(|p| p.as_str())
            .filter(|p| allowed.contains(&PathBuf::from(p)))
            .map(String::from)
            .collect();
        if selected.is_empty() {
            return Err("Archivo inexistente".into());
        }
        return Ok(files_data(&selected));
    }
    Ok(data.clone())
}
fn detach(data: &mut Value, request: &Value) -> Result<Value, String> {
    let extracted = selected(data, request)?;
    if data["kind"] == "image-collection" {
        let id = extracted["imageId"]
            .as_str()
            .ok_or("Selecciona una imagen")?;
        let images = data["images"].as_array_mut().ok_or("Grupo invalido")?;
        images.retain(|image| image["imageId"].as_str() != Some(id));
        if images.len() == 1 {
            let mut remaining = images[0].clone();
            remaining["kind"] = json!("image");
            *data = remaining;
        }
    } else if data["kind"] == "files" {
        let selected = paths(&extracted);
        let remaining: Vec<_> = paths(data)
            .into_iter()
            .filter(|p| !selected.contains(p))
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        *data = files_data(&remaining);
    } else {
        return Err("No es un grupo".into());
    }
    Ok(extracted)
}
pub(crate) fn is_library_view(label: &str) -> bool {
    matches!(label, "main" | "library") || label.starts_with("media-")
}

pub(crate) fn require_library_view(window: &tauri::WebviewWindow) -> Result<(), String> {
    if is_library_view(window.label()) {
        Ok(())
    } else {
        Err("Vista fuera de la biblioteca".into())
    }
}

#[tauri::command]
pub async fn library_action(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    action: String,
    id: Option<String>,
    value: Value,
) -> Result<Value, String> {
    require_library_view(&window)?;
    tauri::async_runtime::spawn_blocking(move||{
    let state=app.state::<Library>();let _guard=GATE.lock().map_err(|_|"Biblioteca ocupada")?;let store=app.state::<Store>();let mut items=rows(&store)?;
    if action=="settings" { return update_settings(&app,&value); }
    let index=id.as_ref().and_then(|id|items.iter().position(|i|i["id"].as_str()==Some(id)));
    if index.is_some_and(|i| items[i]["data"]["processing"].is_object()) {
        match action.as_str() {
            "reveal" => {
                let i=index.unwrap(); let path=items[i]["data"]["processing"]["directory"].as_str().ok_or("Carpeta no disponible")?;
                crate::platform::reveal_path(Path::new(path))?; return Ok(json!(true));
            },
            "pin" | "censor" | "delete" | "clear" | "settings" => {},
            _ => return Err("El video todavia se esta preparando. Los originales estan conservados.".into()),
        }
    }
    match action.as_str(){
      "pin"=>{let i=index.ok_or("Elemento inexistente")?;items[i]["pinned"]=json!(value.as_bool().unwrap_or(false));},
      "censor"=>{
        let i=index.ok_or("Elemento inexistente")?;
        let current=items[i]["sensitive"].as_bool().unwrap_or(false);
        let next=value.as_bool().unwrap_or(!current);
        items[i]["sensitive"]=json!(next);
        if next && items[i]["secretLabel"].as_str().is_none_or(|s| s.is_empty()) {
            items[i]["secretLabel"]=json!("Censurado");
        }
      },
      "purge-secrets"=>{
        items.retain(|i| i["pinned"].as_bool().unwrap_or(false) || !i["sensitive"].as_bool().unwrap_or(false));
      },
      "delete"=>{if let Some(i)=index{items.remove(i);}},
      "delete-batch"=>{
        let ids: HashSet<&str> = value.as_array().into_iter().flatten().filter_map(|v| v.as_str()).collect();
        if !ids.is_empty() { items.retain(|i| !i["id"].as_str().is_some_and(|id| ids.contains(id))); }
      },
      "clear"=>items.retain(|i|i["pinned"].as_bool().unwrap_or(false)),
      "merge"=>{let source=index.ok_or("Elemento inexistente")?;let target=items.iter().position(|i|i["id"]==value).ok_or("Destino inexistente")?;if source==target{return Err("Selecciona otro elemento".into());}let a=items[source]["data"].clone();let b=items[target]["data"].clone();if a["kind"]=="files"&&b["kind"]=="files"{let mut ps=b["paths"].as_array().cloned().unwrap_or_default();ps.extend(a["paths"].as_array().cloned().unwrap_or_default());if ps.len()>10{return Err("Maximo 10 archivos".into());}let ps:Vec<_>=ps.iter().filter_map(|p|p.as_str().map(String::from)).collect();items[target]["data"]=files_data(&ps);}else{let imgs=|d:&Value|->Vec<Value>{if d["kind"]=="image"{vec![d.clone()]}else if d["kind"]=="image-collection"{d["images"].as_array().cloned().unwrap_or_default()}else{vec![]}};let mut images=imgs(&b);let more=imgs(&a);if images.is_empty()||more.is_empty(){return Err("Tipos incompatibles".into());}images.extend(more);if images.len()>10{return Err("Maximo 10 imagenes".into());}items[target]["data"]=json!({"kind":"image-collection","images":images});}items.remove(source);},
      "split"|"remove-part"=>{let i=index.ok_or("Elemento inexistente")?;let part=detach(&mut items[i]["data"],&value)?;if paths(&items[i]["data"]).is_empty(){items.remove(i);}if action=="split"{items.insert(0,json!({"id":uuid::Uuid::new_v4().to_string(),"data":part,"capturedAt":chrono::Utc::now().timestamp_millis(),"hitCount":1,"pinned":false}));}},
      "reveal"=>{let i=index.ok_or("Elemento inexistente")?;let data=selected(&items[i]["data"],&value)?;let path=paths(&data).into_iter().next().filter(|p|p.is_file()).ok_or("Archivo inexistente")?;reveal_file(&path)?;return Ok(json!(true));},
      "copy-path"=>{
        let i=index.ok_or("Elemento inexistente")?;
        let data=selected(&items[i]["data"],&value)?;
        let p=paths(&data);if p.is_empty(){return Err("Los archivos ya no existen".into());}
        crate::video_transcript::copy_paths(&app,&p)?;
        return Ok(json!(true));
      },
      "copy"|"paste"=>{let i=index.ok_or("Elemento inexistente")?;let data=selected(&items[i]["data"],&value)?;if data["kind"]=="text"{app.clipboard().write_text(data["text"].as_str().unwrap_or("")).map_err(|e|e.to_string())?;}else if data["kind"]=="image"{let path=paths(&data).into_iter().next().ok_or("Imagen inexistente")?;let bytes=fs::read(path).map_err(|e|e.to_string())?;let image=tauri::image::Image::from_bytes(&bytes).map_err(|e|e.to_string())?;app.clipboard().write_image(&image).map_err(|e|e.to_string())?;}else{let p=paths(&data);if p.is_empty(){return Err("Los archivos ya no existen".into());}
        let path_only=p.iter().any(|path|path.extension().and_then(|ext|ext.to_str()).is_some_and(|ext|ext.eq_ignore_ascii_case("mp4"))) && state.target.lock().map_err(|_|"Destino ocupado")?.is_some_and(paste::prefers_video_path);
        if path_only {crate::video_transcript::copy_paths(&app,&p)?;}else{crate::video_transcript::copy_files(&app,&p)?;}}
        if data["kind"]=="text"||data["kind"]=="image"{suppress_clipboard(&app);}
        if action=="paste"{
          // A paste is a new use: the item goes to the top, like copying it again.
          let i=index.ok_or("Elemento inexistente")?;
          promote(&mut items,i,chrono::Utc::now().timestamp_millis());
          match save(&store,items) {
            Ok(saved)=>{allow_video_sources(&app,&saved);let _=app.emit("library-changed",());},
            Err(error)=>{let _=store.event(&format!("Portapapeles: no se pudo subir el elemento pegado: {error}"));},
          }
          let target=*state.target.lock().map_err(|_|"Destino ocupado")?;
          drop(_guard);
          hide(&app)?;
          let target=target.ok_or("No hay destino. Contenido copiado para pegar manualmente")?;
          if let Err(err)=paste::restore_and_paste(target) {
            let _=store.event(&format!("Pegado desde portapapeles: {err}"));
            return Err(err);
          }
        }
        return Ok(json!(true));},
      "add"=>{let p:Vec<String>=value.as_array().ok_or("Archivos invalidos")?.iter().filter_map(|p|p.as_str().map(String::from)).filter(|p|Path::new(p).is_file()).take(10).collect();if !p.is_empty(){add(&store,files_data(&p))?;let _=app.emit("library-changed",());}let out=payload(&store)?;return Ok(out);},
      _=>return Err("Accion no disponible todavia".into())
    }
    let items = save(&store, items)?;
    allow_video_sources(&app, &items);
    let _ = app.emit("library-changed", ());
    let startup = crate::startup::cached_enabled().unwrap_or(false);
    let mut config = settings(&store)?;
    if !config.is_object() { config = json!({}); }
    config["launchAtLogin"] = json!(startup);
    Ok(json!({
        "items": items,
        "settings": config,
        "version": env!("CARGO_PKG_VERSION"),
        "isStoreBuild": false,
        "revision": format!("r{}-{}", current_revision(), usize::from(startup))
    }))
}).await.map_err(|e|e.to_string())?
}
#[tauri::command]
pub async fn library_prepare_drag(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    id: String,
    request: Value,
) -> Result<(), String> {
    if window.label() != "library" && !window.label().starts_with("media-") {
        return Err("Arrastre solo desde Biblioteca".into());
    }
    // Pre-stage on pointer-down (never hover) so large videos/files are already
    // exported before OLE DoDragDrop starts without causing disk I/O during cursor sweeps.
    tauri::async_runtime::spawn_blocking(move || {
        let data = rows(&app.state::<Store>())?.into_iter()
            .find(|i| i["id"] == id).ok_or("Elemento inexistente")?;
        let files = paths(&selected(&data["data"], &request)?);
        if files.is_empty() || files.iter().any(|p| !p.is_file()) {
            return Err("El archivo ya no existe".into());
        }
        let (shared, _) = crate::video_transcript::package(&app.state::<Store>(), &files)?;
        crate::video_transcript::share_files(&app, &shared)?;
        let _ = crate::library_media::info(&app, &files[0]);
        Ok(())
    }).await.map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn library_drag(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    id: String,
    request: Value,
) -> Result<(), String> {
    if window.label() != "library" && !window.label().starts_with("media-") {
        return Err("Arrastre solo desde Biblioteca".into());
    }
    let permit = crate::native_drag::reserve()?;
    if !crate::native_drag::button_down() {
        return Err("El arrastre termino antes de empezar. Mantene pulsado el boton del mouse y volve a arrastrar.".into());
    }
    #[cfg(windows)]
    crate::native_drag::release_source_capture(&window)?;
    #[cfg(windows)]
    let source = window.hwnd().map_err(|e| e.to_string())?.0 as usize as i64;
    #[cfg(target_os = "macos")]
    let source = window;
    tauri::async_runtime::spawn_blocking(move || {
    let data = rows(&app.state::<Store>())?
        .into_iter()
        .find(|i| i["id"] == id)
        .ok_or("Elemento inexistente")?;
    let files = paths(&selected(&data["data"], &request)?);
    if files.is_empty() || files.iter().any(|p| !p.is_file()) {
        return Err("El archivo ya no existe".into());
    }
    let preview = crate::library_media::drag_image(&app, &files[0])
        .unwrap_or_else(|_| include_bytes!("../icons/wave/32x32.png").to_vec());
    let (files, _) = crate::video_transcript::package(&app.state::<Store>(), &files)?;
    let files = crate::video_transcript::share_files(&app, &files)?;
    let files: Vec<PathBuf> = files.into_iter().map(PathBuf::from).collect();
    crate::native_drag::run(source, files, preview, permit)
    }).await.map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn library_pick(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        use tauri_plugin_dialog::DialogExt;
        let picked = app.dialog().file().blocking_pick_files();
        if let Some(picked) = picked {
            let store = app.state::<Store>();
            let _guard = GATE.lock().map_err(|_| "Biblioteca ocupada")?;
            for path in picked.into_iter().take(10) {
                if let Ok(path) = path.into_path() {
                    remember_file_unlocked(&store, &path)?;
                }
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn panel_never_opens_by_hover_even_with_old_preferences() {
        assert!(!hover_activation(&json!({"hoverActivation": true})));
        assert!(!hover_activation(&json!({})));
        sync_cached_settings(&json!({"hoverActivation": true, "stickPosition": "right"}));
        assert!(!HOVER_ENABLED.load(Ordering::SeqCst));
    }
    #[test]
    fn repeated_shortcut_nudges_then_reloads_a_stuck_open() {
        assert_eq!(open_retry(Some(Duration::from_millis(100))), OpenRetry::Wait);
        assert_eq!(open_retry(Some(Duration::from_millis(900))), OpenRetry::Nudge);
        assert_eq!(open_retry(Some(Duration::from_secs(5))), OpenRetry::Reload);
        assert_eq!(open_retry(None), OpenRetry::Nudge);
        // A warm panel is nudged before its reload; a panel being created is never reloaded.
        let warm = open_watch_steps(false);
        assert!(!warm[0].1 && warm.last().unwrap().1);
        assert!(warm.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(open_watch_steps(true).iter().all(|(_, reload)| !reload));
    }
    #[test]
    fn pasting_moves_the_item_to_the_top_and_refreshes_it() {
        let mut items = vec![
            json!({"id":"a","capturedAt":30,"hitCount":1}),
            json!({"id":"b","capturedAt":20,"hitCount":2}),
            json!({"id":"c","capturedAt":10}),
        ];
        promote(&mut items, 2, 99);
        let ids: Vec<_> = items.iter().map(|i| i["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["c", "a", "b"]);
        assert_eq!(items[0]["capturedAt"], 99);
        assert_eq!(items[0]["hitCount"], 1);
        promote(&mut items, 0, 100);
        assert_eq!(items[0]["id"], "c");
        assert_eq!(items[0]["hitCount"], 2);
        promote(&mut items, 7, 101);
        assert_eq!(items.len(), 3);
    }
    #[test]
    fn auto_delete_and_history_limit_keep_pinned_and_processing_items() {
        let now = chrono::Utc::now().timestamp_millis();
        let old = now - 49 * 3_600_000;
        let mut items = vec![
            json!({"id":"new","capturedAt":now}),
            json!({"id":"old","capturedAt":old}),
            json!({"id":"pinned-old","capturedAt":old,"pinned":true}),
            json!({"id":"video","capturedAt":old,"data":{"processing":{}}}),
        ];
        retain_items(&mut items, &json!({"autoDeleteHours":48}));
        let ids: Vec<_> = items.iter().map(|i| i["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["new", "pinned-old", "video"]);
        let mut kept = vec![json!({"id":"old","capturedAt":old})];
        retain_items(&mut kept, &json!({"autoDeleteHours":0}));
        assert_eq!(kept.len(), 1, "0 hours keeps everything");
    }
    #[test]
    fn snapshot_reuses_reads_preserves_retention_and_revision() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        store.put("library_settings", &json!({"historyLimit":10,"autoDeleteHours":1})).unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        let mut items: Vec<Value> = (0..20).map(|i| json!({"id":i,"capturedAt":now,"data":{"kind":"text","text":"reference"}})).collect();
        items.insert(0, json!({"id":"expired","capturedAt":0}));
        items.push(json!({"id":"pinned","capturedAt":0,"pinned":true}));
        items.push(json!({"id":"processing","capturedAt":0,"data":{"processing":{}}}));
        store.put("library_items", &items).unwrap();
        let expected = payload(&store).unwrap();
        store.put("library_items", &items).unwrap();
        let actual = state_snapshot(&store, None, false).unwrap();
        assert_eq!(actual["items"], expected["items"]);
        assert_eq!(actual["settings"], expected["settings"]);
        assert_eq!(rows(&store).unwrap(), actual["items"].as_array().unwrap().clone());
        assert_eq!(actual["items"].as_array().unwrap().len(),12);
        assert_eq!(state_snapshot(&store, actual["revision"].as_str(), false).unwrap(), json!({"unchanged":true}));
        assert_ne!(state_snapshot(&store, actual["revision"].as_str(), true).unwrap(), json!({"unchanged":true}));
    }

    #[test]
    fn snapshot_synthetic_comparison() {
        use std::{hash::{Hash,Hasher},time::Instant};
        for count in [0,250,1000] {
            let store = Store::open(Path::new(":memory:")).unwrap();
            store.put("library_settings", &json!({"historyLimit":1000,"autoDeleteHours":0})).unwrap();
            let items: Vec<Value> = (0..count).map(|i| json!({"id":i,"capturedAt":0,"data":{"kind":"text","text":"synthetic reference ".repeat(20)}})).collect();
            store.put("library_items", &items).unwrap();
            let old = |revision: Option<&str>| {
                let items=save(&store,rows(&store).unwrap()).unwrap();
                let mut hash=std::collections::hash_map::DefaultHasher::new();
                serde_json::to_string(&(items,settings(&store).unwrap(),false)).unwrap().hash(&mut hash);
                let current=format!("{:x}",hash.finish());
                if revision==Some(&current) {return json!({"unchanged":true});}
                let mut value=payload(&store).unwrap();value["revision"]=json!(current);value
            };
            let expected=old(None);assert_eq!(expected,state_snapshot(&store,None,false).unwrap());
            for revision in [None,expected["revision"].as_str()] {
                assert_eq!(old(revision),state_snapshot(&store,revision,false).unwrap());
                let mut before=vec![];let mut after=vec![];
                for iteration in 0..21 {
                    let mut measure_old=||{let at=Instant::now();std::hint::black_box(old(revision));before.push(at.elapsed());};
                    let mut measure_new=||{let at=Instant::now();std::hint::black_box(state_snapshot(&store,revision,false).unwrap());after.push(at.elapsed());};
                    if iteration%2==0 {measure_old();measure_new();} else {measure_new();measure_old();}
                }
                before.sort();after.sort();
                println!("library snapshot items={count} unchanged={} baseline={:?} candidate={:?}; static SELECT counts changed 8->2, unchanged 4->2",revision.is_some(),before[10],after[10]);
            }
        }
    }
    #[test]
    fn video_processing_survives_retention_and_keeps_identity_when_ready() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let directory = Path::new("screen-recordings/test-session");
        processing_video(&store, directory, 2400.).unwrap();
        processing_video(&store, directory, 2400.).unwrap();
        let mut items = rows(&store).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["data"]["processing"]["seconds"], 2400.);
        items[0]["capturedAt"] = json!(0);
        store.put("library_items", &items).unwrap();
        assert_eq!(save(&store, items).unwrap().len(), 1);
        let path = Path::new("ready.mp4");
        add(&store, files_data(&["ready.mp4".into()])).unwrap();
        finish_processing_video(&store, directory, Some(path), "").unwrap();
        let items = rows(&store).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], "test-session");
        assert!(items[0]["data"]["processing"].is_null());
        assert_eq!(items[0]["data"]["paths"][0], "ready.mp4");
    }
    #[test]
    fn interrupted_processing_remains_visible_and_deleted_cards_stay_deleted() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let directory = Path::new("screen-recordings/interrupted");
        processing_video(&store, directory, 1800.).unwrap();
        recover_processing_videos(&store).unwrap();
        assert_eq!(rows(&store).unwrap()[0]["data"]["processing"]["status"], "error");
        store.put("library_items", &Vec::<Value>::new()).unwrap();
        finish_processing_video(&store, directory, None, "failure").unwrap();
        assert!(rows(&store).unwrap().is_empty());
        store.put("library_settings", &json!({"incognito":true})).unwrap();
        processing_video(&store, directory, 1800.).unwrap();
        assert!(rows(&store).unwrap().is_empty());
    }
    #[test]
    fn main_library_preferences_reject_invalid_limits_and_flags() {
        assert!(validate_preferences(&json!({"captureGlobal":true,"historyLimit":250,"autoDeleteHours":0})).is_ok());
        for value in [json!({"historyLimit":0}),json!({"historyLimit":1001}),json!({"autoDeleteHours":-1}),json!({"transcribeVideo":"yes"}),json!({"backgroundColor":"red"}),json!({"backgroundColor":"#abcd"}),json!({"backgroundColor":null})] { assert!(validate_preferences(&value).is_err()); }
        assert!(validate_preferences(&json!({"backgroundColor":"#9024DC"})).is_ok());
    }
    #[test]
    fn identical_capture_keeps_id_and_pin_but_updates_the_real_file() {
        let s = Store::open(Path::new(":memory:")).unwrap();
        add(
            &s,
            json!({"kind":"image","imageId":"clipboard.png","fingerprint":"same"}),
        )
        .unwrap();
        let mut items = rows(&s).unwrap();
        let id = items[0]["id"].clone();
        items[0]["pinned"] = json!(true);
        s.put("library_items", &items).unwrap();
        add(
            &s,
            json!({"kind":"image","imageId":"capture.png","fingerprint":"same"}),
        )
        .unwrap();
        let items = rows(&s).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], id);
        assert_eq!(items[0]["pinned"], true);
        assert_eq!(items[0]["data"]["imageId"], "capture.png");
    }
    #[test]
    fn retention_preserves_pins_and_limits_recent() {
        let s = Store::open(Path::new(":memory:")).unwrap();
        s.put(
            "library_settings",
            &json!({"historyLimit":10,"autoDeleteHours":1}),
        )
        .unwrap();
        let mut items = vec![json!({"id":"pin","pinned":true,"capturedAt":0})];
        for n in 0..25 {
            items.push(json!({"id":n,"capturedAt":chrono::Utc::now().timestamp_millis()}));
        }
        assert_eq!(save(&s, items).unwrap().len(), 11);
    }
    #[test]
    fn repeated_text_is_deduplicated() {
        let s = Store::open(Path::new(":memory:")).unwrap();
        let data = json!({"kind":"text","text":"test","isUrl":false});
        add(&s, data.clone()).unwrap();
        add(&s, data).unwrap();
        assert_eq!(rows(&s).unwrap().len(), 1);
        assert_eq!(rows(&s).unwrap()[0]["hitCount"], 2);
    }
    #[test]
    fn repeated_copy_refreshes_expired_item_and_moves_it_first() {
        let s = Store::open(Path::new(":memory:")).unwrap();
        let data = json!({"kind":"text","text":"again"});
        s.put("library_items", &vec![
            json!({"id":"other","pinned":true,"capturedAt":1}),
            json!({"id":"reused","data":data,"capturedAt":1,"hitCount":3}),
        ]).unwrap();
        add(&s, data).unwrap();
        let items = rows(&s).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["id"], "reused");
        assert_eq!(items[0]["hitCount"], 4);
        assert!(items[0]["capturedAt"].as_i64().unwrap() > 1);
    }
    #[test]
    fn expired_rows_do_not_consume_history_capacity() {
        let s = Store::open(Path::new(":memory:")).unwrap();
        s.put("library_settings", &json!({"historyLimit":10,"autoDeleteHours":1})).unwrap();
        let mut items: Vec<_> = (0..10).map(|n| json!({"id":n,"capturedAt":1})).collect();
        items.push(json!({"id":"recent","capturedAt":chrono::Utc::now().timestamp_millis()}));
        let saved = save(&s, items).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0]["id"], "recent");
    }
    #[test]
    fn groups_normalize_after_detaching_and_reject_foreign_paths() {
        let mut images =
            json!({"kind":"image-collection","images":[{"imageId":"a.png"},{"imageId":"b.png"}]});
        assert_eq!(
            detach(&mut images, &json!({"imageId":"a.png"})).unwrap()["kind"],
            "image"
        );
        assert_eq!(images["kind"], "image");
        assert_eq!(images["imageId"], "b.png");
        let mut files = files_data(&["a.mp4".into(), "b.pdf".into()]);
        assert!(selected(&files, &json!({"paths":["not-in-history.txt"]})).is_err());
        detach(&mut files, &json!({"paths":["a.mp4"]})).unwrap();
        assert_eq!(paths(&files), vec![PathBuf::from("b.pdf")]);
        assert_eq!(files["entries"].as_array().unwrap().len(), 1);
    }
    #[test]
    fn incognito_does_not_add_capture_items() {
        let s = Store::open(Path::new(":memory:")).unwrap();
        s.put("library_settings", &json!({"incognito":true}))
            .unwrap();
        remember_file(&s, Path::new("fixture.mp4")).unwrap();
        assert!(rows(&s).unwrap().is_empty());
    }
    #[test]
    fn expiration_can_be_disabled_and_expired_unpinned_items_are_removed() {
        let s = Store::open(Path::new(":memory:")).unwrap();
        let old = json!({"id":"old","capturedAt":1});
        assert!(save(&s, vec![old.clone()]).unwrap().is_empty());
        s.put("library_settings", &json!({"autoDeleteHours":0}))
            .unwrap();
        assert_eq!(save(&s, vec![old]).unwrap().len(), 1);
    }
}
#[tauri::command]
pub async fn library_toggle(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || toggle(app))
        .await
        .map_err(|e| e.to_string())?
}
/// Removes unreferenced images in `library-images` and stale preview thumbnails.
/// Returns `(files_removed, bytes_freed)`.
pub(crate) fn prune_orphans_now(app: &tauri::AppHandle) -> (usize, u64) {
    let Ok(_guard) = GATE.lock() else {
        return (0, 0);
    };
    let store = app.state::<Store>();
    let Ok(items) = rows(&store).and_then(|items| save(&store, items)) else {
        return (0, 0);
    };
    let previews_before = app
        .path()
        .app_cache_dir()
        .ok()
        .map(|d| crate::retention::temp_sweep::dir_size_bytes(&d.join("media-previews")))
        .unwrap_or(0);
    crate::library_media::prune_previews(&items);
    let previews_after = app
        .path()
        .app_cache_dir()
        .ok()
        .map(|d| crate::retention::temp_sweep::dir_size_bytes(&d.join("media-previews")))
        .unwrap_or(0);
    let mut removed = 0usize;
    let mut freed = previews_before.saturating_sub(previews_after);
    if let Ok(root) = app.path().app_data_dir() {
        let directory = root.join("library-images");
        let used: HashSet<PathBuf> = items.iter().flat_map(|i| paths(&i["data"])).collect();
        if let Some(entries) = is_managed_directory(&directory)
            .then(|| fs::read_dir(&directory).ok())
            .flatten()
        {
            for entry in entries.flatten() {
                let path = entry.path();
                if managed_image(&path, &directory)
                    && !used.contains(&path)
                    && fs::symlink_metadata(&path).is_ok_and(|m| is_plain_file(&m))
                {
                    let len = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    if fs::remove_file(&path).is_ok() {
                        removed += 1;
                        freed = freed.saturating_add(len);
                    }
                }
            }
        }
    }
    (removed, freed)
}

/// Seconds a hidden panel stays resumed (but invisible, LOW memory target) before
/// `TrySuspend` freezes its renderer. Quick close/reopen cycles skip the resume cost.
const SUSPEND_AFTER_HIDE: Duration = Duration::from_secs(10);
/// Seconds after hiding before the full-monitor transparent WebView2 is destroyed
/// so Chromium releases its renderer and GPU compositing buffers (~100-150 MB).
const DESTROY_AFTER_HIDE_NORMAL: Duration = Duration::from_secs(90);
const DESTROY_AFTER_HIDE_LOW_RAM: Duration = Duration::from_secs(30);
static BUILD: Mutex<()> = Mutex::new(());
static COLD_OPEN: AtomicBool = AtomicBool::new(false);
fn schedule_idle_suspend(app: &tauri::AppHandle, hide_gen: u64) {
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(SUSPEND_AFTER_HIDE);
        let state = app.state::<Library>();
        if state.hide_gen.load(Ordering::SeqCst) != hide_gen || state.is_open_requested() {
            return;
        }
        if let Some(window) = app.get_webview_window("library") {
            if !window.is_visible().unwrap_or(true) {
                park_webview(&window, hide_gen, true);
            }
        }
        let lean = crate::memory_guard::lean();
        let wait = if lean {
            DESTROY_AFTER_HIDE_LOW_RAM
        } else {
            DESTROY_AFTER_HIDE_NORMAL
        }
        .saturating_sub(SUSPEND_AFTER_HIDE);
        std::thread::sleep(wait);
        let Ok(_guard) = BUILD.lock() else {
            return;
        };
        let state = app.state::<Library>();
        if state.hide_gen.load(Ordering::SeqCst) != hide_gen || state.is_open_requested() {
            return;
        }
        if let Some(window) = crate::lifecycle::usable(&app, "library") {
            if !window.is_visible().unwrap_or(true) {
                let _ = crate::lifecycle::retire(&window);
            }
        }
    });
}
#[cfg(windows)]
fn park_webview(window: &tauri::WebviewWindow, hide_gen: u64, suspend: bool) {
    let window_copy = window.clone();
    let _ = window.with_webview(move |webview| unsafe {
        use webview2_com::{Microsoft::Web::WebView2::Win32::{ICoreWebView2_3, ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW}, TrySuspendCompletedHandler};
        use windows::core::Interface;
        let shelf = window_copy.state::<Library>();
        if shelf.hide_gen.load(Ordering::SeqCst) != hide_gen || shelf.is_open_requested()
            || crate::floating_window::on_screen(&window_copy) { return; }
        let controller = webview.controller();
        if controller.SetIsVisible(false).is_err() { return; }
        let Ok(core) = controller.CoreWebView2() else { return; };
        if let Ok(memory) = core.cast::<ICoreWebView2_19>() {
            let _ = memory.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
        }
        if suspend && shelf.hide_gen.load(Ordering::SeqCst) == hide_gen && !shelf.is_open_requested() {
            if let Ok(core) = core.cast::<ICoreWebView2_3>() {
                let handler = TrySuspendCompletedHandler::create(Box::new(move |_, suspended| {
                    let generation = window_copy.state::<Library>().open_gen.load(Ordering::SeqCst);
                    if suspended && generation != 0 { wake_webview(&window_copy, generation, false); }
                    Ok(())
                }));
                let _ = core.TrySuspend(&handler);
            }
        }
    });
}

#[cfg(not(windows))]
fn park_webview(window: &tauri::WebviewWindow, _hide_gen: u64, _suspend: bool) {
    crate::set_webview_visible(window, false);
}

fn wake_webview(window: &tauri::WebviewWindow, generation: u64, notify: bool) {
    let current = window.clone();
    #[cfg(windows)]
    let _ = window.with_webview(move |webview| unsafe {
        use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2_3, ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL};
        use windows::core::Interface;
        if current.state::<Library>().open_gen.load(Ordering::SeqCst) != generation { return; }
        let controller = webview.controller();
        if let Ok(core) = controller.CoreWebView2() {
            if let Ok(suspension) = core.cast::<ICoreWebView2_3>() { let _ = suspension.Resume(); }
            if let Ok(memory) = core.cast::<ICoreWebView2_19>() {
                let _ = memory.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
            }
        }
        if controller.SetIsVisible(true).is_ok() && notify {
            let _ = current.emit("library-open", generation);
        }
    });
    #[cfg(not(windows))]
    if current.state::<Library>().open_gen.load(Ordering::SeqCst) == generation && notify {
        let _ = current.emit("library-open", generation);
    }
}

fn park(app: &tauri::AppHandle, window: &tauri::WebviewWindow, hide_gen: u64) {
    park_webview(window, hide_gen, false);
    schedule_idle_suspend(app, hide_gen);
}
pub(crate) fn hide(app: &tauri::AppHandle) -> Result<(), String> {
    let shelf = app.state::<Library>();
    let previous = shelf.open_gen.load(Ordering::SeqCst);
    let hide_gen = shelf.clear_open();
    if let Some(window) = app.get_webview_window("library") {
        let _ = window.emit("library-close", previous);
        crate::floating_window::hide_passive(&window)?;
        park(app, &window, hide_gen);
    }
    Ok(())
}
/// Keeps a long-lived panel on its monitor's current work area (resolution or
/// taskbar changes while it was parked). Only touches the window when it differs.
fn fit_to_monitor(w: &tauri::WebviewWindow) {
    let Ok(Some(m)) = w.current_monitor().or_else(|_| w.primary_monitor()) else { return; };
    let work = m.work_area();
    let size = tauri::PhysicalSize::new(work.size.width, work.size.height);
    let position = tauri::PhysicalPosition::new(work.position.x, work.position.y);
    if w.inner_size().ok() != Some(size) {
        let _ = w.set_size(size);
    }
    if w.outer_position().ok() != Some(position) {
        let _ = w.set_position(position);
    }
}
fn build(app: &tauri::AppHandle) -> Result<tauri::WebviewWindow, String> {
    let w = tauri::WebviewWindowBuilder::new(
        app,
        "library",
        tauri::WebviewUrl::App("library/browser-preview.html".into()),
    )
    .title("Whispera - Biblioteca")
    .inner_size(740., 720.)
    .decorations(false)
    .shadow(false)
    .transparent(true)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(false)
    .focused(false)
    .visible(false)
    .build()
    .map_err(|e| e.to_string())?;
    crate::floating_window::apply(&w)?;
    #[cfg(not(windows))]
    w.set_ignore_cursor_events(true).map_err(|e| e.to_string())?;
    fit_to_monitor(&w);
    crate::memory_guard::watch_renderer(&w);
    Ok(w)
}
/// What a repeated shortcut does while the previous open has not presented yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenRetry { Wait, Nudge, Reload }
/// Below `OPEN_NUDGE_AFTER` the open is normal; past `OPEN_STUCK_AFTER` it is stuck.
const OPEN_NUDGE_AFTER: Duration = Duration::from_millis(600);
const OPEN_STUCK_AFTER: Duration = Duration::from_secs(4);
fn open_retry(waited: Option<Duration>) -> OpenRetry {
    match waited {
        None => OpenRetry::Nudge,
        Some(waited) if waited < OPEN_NUDGE_AFTER => OpenRetry::Wait,
        Some(waited) if waited < OPEN_STUCK_AFTER => OpenRetry::Nudge,
        Some(_) => OpenRetry::Reload,
    }
}
/// Steps the open watchdog takes while a panel has not presented: `(after, reload)`.
/// The open event is repeated first (cheap, idempotent per generation: a lost event or a
/// throttled first frame no longer costs a full reload); a warm panel reloads at 2 s as
/// before. A panel still being created only gets the event again: reloading a page that is
/// slow to load (paging under low RAM) would start it over.
fn open_watch_steps(cold: bool) -> &'static [(Duration, bool)] {
    const WARM: [(Duration, bool); 2] = [(Duration::from_millis(700), false), (Duration::from_secs(2), true)];
    const COLD: [(Duration, bool); 2] = [(Duration::from_millis(1500), false), (Duration::from_secs(4), false)];
    if cold { &COLD } else { &WARM }
}
fn watch_open(app: &tauri::AppHandle, generation: u64, cold: bool) {
    let watch = app.clone();
    let _ = std::thread::Builder::new()
        .name("whispera-library-open".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let started = std::time::Instant::now();
            for &(after, reload) in open_watch_steps(cold) {
                std::thread::sleep(after.saturating_sub(started.elapsed()));
                let shelf = watch.state::<Library>();
                if shelf.open_gen.load(Ordering::SeqCst) != generation
                    || shelf.presented_gen.load(Ordering::SeqCst) == generation
                {
                    return;
                }
                let Some(w) = watch.get_webview_window("library") else { return; };
                if reload {
                    let _ = watch.state::<Store>().event("Portapapeles sin respuesta: recargando el panel");
                    if let Ok(url) = w.url() { let _ = w.navigate(url); }
                } else {
                    wake_webview(&w, generation, true);
                }
            }
        });
}
fn toggle(app: tauri::AppHandle) -> Result<(), String> {
    let _guard = BUILD.lock().map_err(|_| "Biblioteca ocupada")?;
    if let Some(w) = crate::lifecycle::usable(&app, "library") {
        let shelf = app.state::<Library>();
        let current = shelf.open_gen.load(Ordering::SeqCst);
        if current != 0 && shelf.presented_gen.load(Ordering::SeqCst) == current {
            drop(_guard);
            return hide(&app);
        }
        if current != 0 && shelf.explicit_open.load(Ordering::SeqCst) {
            // The shortcut again while an open is still on its way: never ignore it. A
            // panel that did not present yet is nudged (and reloaded once it is clearly stuck).
            let waited = shelf.opening.lock().ok().and_then(|o| *o).map(|at| at.elapsed());
            match open_retry(waited) {
                OpenRetry::Wait => {}
                OpenRetry::Nudge => wake_webview(&w, current, true),
                OpenRetry::Reload => {
                    let _ = app.state::<Store>().event("Portapapeles trabado al abrir: recargando el panel");
                    if let Ok(url) = w.url() { let _ = w.navigate(url); }
                    if let Ok(mut opening) = shelf.opening.lock() { *opening = Some(std::time::Instant::now()); }
                }
            }
            return Ok(());
        }
        *app.state::<Library>().opening.lock().map_err(|_|"Biblioteca ocupada")? = Some(std::time::Instant::now());
        *app.state::<Library>()
            .target
            .lock()
            .map_err(|_| "Destino ocupado")? = paste::capture();
        let gen = app.state::<Library>().begin_open(true);
        COLD_OPEN.store(false, Ordering::SeqCst);
        fit_to_monitor(&w);
        wake_webview(&w, gen, true);
        watch_open(&app, gen, false);
        return Ok(()); // The frontend commits its hit region before showing.
    }
    *app.state::<Library>().opening.lock().map_err(|_|"Biblioteca ocupada")? = Some(std::time::Instant::now());
    *app.state::<Library>()
        .target
        .lock()
        .map_err(|_| "Destino ocupado")? = paste::capture();
    // Request the open before the page loads: on hydration it asks `pending`.
    let generation = app.state::<Library>().begin_open(true);
    COLD_OPEN.store(true, Ordering::SeqCst);
    match build(&app) {
        Ok(window) => {
            wake_webview(&window, generation, true);
            watch_open(&app, generation, true);
        }
        Err(error) => {
            app.state::<Library>().clear_open();
            return Err(error);
        }
    }
    Ok(())
}
#[tauri::command]
pub fn library_window(app: tauri::AppHandle, window: tauri::WebviewWindow, operation: String, generation: Option<u64>, painted: Option<bool>) -> Result<Value, String> {
    if window.label() != "library" {
        return Err("Ventana invalida".into());
    }
    let shelf = app.state::<Library>();
    let current = shelf.open_gen.load(Ordering::SeqCst);
    match operation.as_str() {
        "pending" => Ok(if current == 0 { json!(false) } else { json!(current) }),
        "show" => {
            if current == 0 || generation != Some(current) { return Ok(json!(false)); }
            wake_webview(&window, current, false);
            crate::floating_window::show_preserving_region(&window)?;
            #[cfg(not(windows))]
            window.set_ignore_cursor_events(false).map_err(|e| e.to_string())?;
            if shelf.open_gen.load(Ordering::SeqCst) != current { return Ok(json!(false)); }
            shelf.presented_gen.store(current, Ordering::SeqCst);
            if let Ok(mut started) = app.state::<Library>().opening.lock() {
                if let Some(started) = started.take() {
                    let cold = if COLD_OPEN.swap(false, Ordering::SeqCst) { " (panel recién creado)" } else { "" };
                    let frame = if painted == Some(true) { "dos cuadros del renderer" } else { "layout listo; sin cuadro confirmado" };
                    let _ = app.state::<Store>().event(&format!("Portapapeles #{current}: HWND mostrado a {} ms ({frame}){cold}", started.elapsed().as_millis()));
                }
            }
            Ok(Value::Null)
        },
        "hide" => {
            if current == 0 || generation != Some(current) { return Ok(json!(false)); }
            let hide_gen = shelf.clear_open();
            crate::floating_window::hide_passive(&window)?;
            park(&app, &window, hide_gen);
            Ok(Value::Null)
        },
        "focus" => window.set_focus().map(|_| Value::Null).map_err(|e| e.to_string()),
        "blur" => Ok(Value::Null),
        _ => return Err("Accion invalida".into()),
    }
}
#[tauri::command]
pub fn library_cursor(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<Value, String> {
    if window.label() != "library" {
        return Err("Ventana invalida".into());
    }
    let origin = window.outer_position().map_err(|e| e.to_string())?;
    let size = window.inner_size().map_err(|e| e.to_string())?;
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let cursor = {
        let mut point = windows::Win32::Foundation::POINT::default();
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point).map_err(|e| e.to_string())?; }
        tauri::PhysicalPosition::new(point.x as f64, point.y as f64)
    };
    #[cfg(target_os = "macos")]
    let cursor = window.cursor_position().map_err(|e| e.to_string())?;
    let stick = u8_to_stick(STICK_POSITION.load(Ordering::SeqCst));
    #[allow(unused_mut)]
    let mut value = json!({"x":(cursor.x-origin.x as f64)/scale,"y":(cursor.y-origin.y as f64)/scale,"displayWidth":size.width as f64/scale,"displayHeight":size.height as f64/scale,"stickPosition":stick});
    #[cfg(windows)]
    pointer_buttons(&app, &mut value);
    Ok(value)
}
#[cfg(windows)]
fn any_mouse_button_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    [VK_LBUTTON, VK_RBUTTON].iter().any(|key| (unsafe { GetAsyncKeyState(i32::from(key.0)) } as u16) & 0x8000 != 0)
}
// Track mouse clicks via live down-state transition (never the sticky 0x0001 bit, which fired
// false closes 400 ms after Alt+C from pre-open clicks).
#[cfg(windows)]
fn pointer_buttons(app: &tauri::AppHandle, value: &mut Value) {
    let down = any_mouse_button_down();
    let prev = app.state::<Library>().pointer_was_down.swap(down, Ordering::SeqCst);
    value["down"] = json!(down);
    value["clicked"] = json!(down && !prev);
}
/// Where the closed shelf waits for the pointer, in physical pixels.
#[cfg(windows)]
struct Edge { x: i32, y: i32, width: i32, height: i32, scale: f64, stick: &'static str }
#[cfg(windows)]
impl Edge {
    fn read(window: &tauri::WebviewWindow) -> Option<Self> {
        if !HOVER_ENABLED.load(Ordering::SeqCst) { return None; }
        let (origin, size) = (window.outer_position().ok()?, window.inner_size().ok()?);
        Some(Self {
            x: origin.x,
            y: origin.y,
            width: size.width as i32,
            height: size.height as i32,
            scale: window.scale_factor().ok()?,
            stick: u8_to_stick(STICK_POSITION.load(Ordering::SeqCst)),
        })
    }
    /// Narrow edge trigger band (8 px logical) so sidebars never trigger accidental opens.
    fn near(&self, x: i32, y: i32) -> bool {
        let band = (8. * self.scale).max(4.) as i32;
        let inside = x >= self.x && x <= self.x + self.width && y >= self.y && y <= self.y + self.height;
        inside && match self.stick {
            "right" => x >= self.x + self.width - band,
            "top" => y <= self.y + band,
            _ => x <= self.x + band,
        }
    }
}
/// Sleeps completely (0 CPU wakeups, 0 SQLite reads) whenever hover-to-open is disabled.
#[cfg(windows)]
fn watch_edge(app: tauri::AppHandle) {
    let _ = std::thread::Builder::new().name("whispera-library-edge".into()).spawn(move || {
        let mut edge: Option<Edge> = None;
        let mut read = std::time::Instant::now() - Duration::from_secs(60);
        let mut was_near = false;
        loop {
            if !HOVER_ENABLED.load(Ordering::SeqCst) {
                edge = None;
                was_near = false;
                if let Ok(guard) = HOVER_WAKE_LOCK.lock() {
                    drop(HOVER_WAKE.wait_while(guard, |_| !HOVER_ENABLED.load(Ordering::SeqCst)));
                }
                read = std::time::Instant::now() - Duration::from_secs(60);
                continue;
            }
            std::thread::sleep(Duration::from_millis(80));
            let Some(window) = app.get_webview_window("library") else {
                was_near = false;
                continue;
            };
            if window.is_visible().unwrap_or(false) {
                was_near = false;
                continue;
            }
            if read.elapsed() >= Duration::from_secs(2) || edge.is_none() {
                edge = Edge::read(&window);
                read = std::time::Instant::now();
            }
            let Some(current_edge) = &edge else { was_near = false; continue; };
            let mut point = windows::Win32::Foundation::POINT::default();
            if unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point) }.is_err() { continue; }
            let near = current_edge.near(point.x, point.y);
            // Always send leaving coordinates so the frontend cancels pending dwell cleanly.
            if near || was_near {
                if near && !was_near {
                    let state = app.state::<Library>();
                    if let Ok(mut target) = state.target.lock() {
                        *target = paste::capture();
                    }
                    let generation = state.open_gen.load(Ordering::SeqCst);
                    let generation = if generation == 0 { state.begin_open(false) } else { generation };
                    wake_webview(&window, generation, false);
                } else if !near && was_near {
                    let state = app.state::<Library>();
                    if !state.explicit_open.load(Ordering::SeqCst) && !window.is_visible().unwrap_or(false) {
                        let hide_gen = state.clear_open();
                        park(&app, &window, hide_gen);
                    }
                }
                let mut value = json!({"x":(point.x-current_edge.x) as f64/current_edge.scale,"y":(point.y-current_edge.y) as f64/current_edge.scale,
                    "displayWidth":current_edge.width as f64/current_edge.scale,"displayHeight":current_edge.height as f64/current_edge.scale,"stickPosition":current_edge.stick});
                pointer_buttons(&app, &mut value);
                let _ = app.emit_to("library", "library-cursor", value);
            }
            was_near = near;
        }
    });
}
