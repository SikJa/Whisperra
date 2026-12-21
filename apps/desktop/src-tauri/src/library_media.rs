use crate::{library, storage::Store};
use base64::Engine;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    process::Command,
    sync::{Condvar, Mutex, OnceLock},
};
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

const MAX_CONCURRENT_PREVIEWS: usize = 2;

static AUTHORIZED_CACHE: OnceLock<Mutex<Option<HashSet<String>>>> = OnceLock::new();

fn authorized_cache() -> &'static Mutex<Option<HashSet<String>>> {
    AUTHORIZED_CACHE.get_or_init(|| Mutex::new(None))
}

pub(crate) fn sync_authorized(items: &[Value]) {
    let mut set = HashSet::new();
    for item in items {
        for path in library::paths(&item["data"]) {
            set.insert(path.to_string_lossy().into_owned());
        }
    }
    if let Ok(mut guard) = authorized_cache().lock() {
        *guard = Some(set);
    }
}

struct PreviewLimiter {
    state: Mutex<PreviewState>,
    cv: Condvar,
}

#[derive(Default)]
struct PreviewState {
    active: usize,
    in_flight: HashSet<PathBuf>,
}

static PREVIEW_LIMITER: OnceLock<PreviewLimiter> = OnceLock::new();

fn preview_limiter() -> &'static PreviewLimiter {
    PREVIEW_LIMITER.get_or_init(|| PreviewLimiter {
        state: Mutex::new(PreviewState::default()),
        cv: Condvar::new(),
    })
}

struct PreviewPermit {
    key: PathBuf,
}

impl Drop for PreviewPermit {
    fn drop(&mut self) {
        let limiter = preview_limiter();
        let mut state = limiter.state.lock().unwrap_or_else(|e| e.into_inner());
        state.in_flight.remove(&self.key);
        state.active = state.active.saturating_sub(1);
        limiter.cv.notify_all();
    }
}

fn acquire_preview(key: PathBuf) -> Result<PreviewPermit, String> {
    let limiter = preview_limiter();
    let mut state = limiter.state.lock().map_err(|_| "Miniatura ocupada")?;
    while state.in_flight.contains(&key) || state.active >= MAX_CONCURRENT_PREVIEWS {
        state = limiter.cv.wait(state).map_err(|_| "Miniatura ocupada")?;
    }
    state.in_flight.insert(key.clone());
    state.active += 1;
    Ok(PreviewPermit { key })
}

fn write_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let temp = target.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    fs::write(&temp, bytes).map_err(|e| e.to_string())?;
    if let Err(err) = fs::rename(&temp, target) {
        let _ = fs::remove_file(&temp);
        return Err(err.to_string());
    }
    Ok(())
}

pub fn is_video(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "mp4" | "webm" | "mov" | "mkv" | "avi"
    )
}
fn authorized(app: &tauri::AppHandle, path: &Path) -> Result<(), String> {
    check_authorized(app, path).map(|_| ())
}

fn check_authorized(app: &tauri::AppHandle, path: &Path) -> Result<std::sync::MutexGuard<'static, Option<HashSet<String>>>, String> {
    let guard = authorized_cache().lock().map_err(|_| "Biblioteca ocupada")?;
    let found = match guard.as_ref() {
        Some(live) => live.contains(path.to_string_lossy().as_ref()),
        None => library::rows(&app.state::<Store>())?.iter()
            .any(|item| library::paths(&item["data"]).iter().any(|source| source == path)),
    };
    if found && path.is_file() { Ok(guard) } else { Err("Archivo fuera de la biblioteca".into()) }
}
pub(crate) const IMAGE_SCHEME: &str = "whispera-image";

pub(crate) fn image_mime(ext: &str) -> Option<&'static str> {
    Some(match ext.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "tif" | "tiff" => "image/tiff",
        _ => return None,
    })
}

fn decode_image_request(uri_path: &str) -> Option<(PathBuf, bool)> {
    // Tauri's convertFileSrc encodes the entire argument into the URL path.
    let encoded = uri_path.strip_prefix('/')?;
    if encoded.is_empty() || encoded.contains(['/', '&', '+', '#', '?']) {
        return None;
    }
    let url = tauri::Url::parse(&format!("http://localhost/?file={encoded}")).ok()?;
    let (_, value) = url.query_pairs().next()?;
    let thumb = value.starts_with("thumbnail:");
    let source = PathBuf::from(value.strip_prefix("thumbnail:").unwrap_or(&value));
    source.is_absolute().then_some((source, thumb))
}

pub(crate) fn serve_image(
    context: tauri::UriSchemeContext<'_, tauri::Wry>,
    request: tauri::http::Request<Vec<u8>>,
    responder: tauri::UriSchemeResponder,
) {
    use tauri::http::{Method, Response, StatusCode};
    let allowed = library::is_library_view(context.webview_label()) && request.method() == Method::GET;
    let app = context.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let result = (|| {
            if !allowed { return None; }
            let (source, thumb) = decode_image_request(request.uri().path())?;
            let mime = image_mime(source.extension()?.to_str()?)?;
            authorized(&app, &source).ok()?;
            let (file, mime) = if thumb {
                (cache_path_in(PREVIEWS_DIR.get()?, &source).ok()?, "image/png")
            } else {
                (source.clone(), mime)
            };
            let bytes = fs::read(file).ok()?;
            let _live = check_authorized(&app, &source).ok()?;
            Some((mime, bytes))
        })();
        let response = Response::builder()
            .header("Cache-Control", "no-store")
            .header("Access-Control-Allow-Origin", "*")
            .header("Content-Security-Policy", "sandbox; default-src 'none'")
            .header("X-Content-Type-Options", "nosniff");
        let response = match result {
            Some((mime, bytes)) => response.header("Content-Type", mime).body(bytes),
            None => response.status(StatusCode::NOT_FOUND).body(Vec::new()),
        };
        responder.respond(response.unwrap_or_default());
    });
}

pub(crate) fn duration(stderr: &str) -> Option<f64> {
    let time = stderr.split("Duration: ").nth(1)?.split(',').next()?;
    let parts: Vec<f64> = time
        .split(':')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    (parts.len() == 3).then(|| parts[0] * 3600. + parts[1] * 60. + parts[2])
}
fn previews_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("media-previews"))
}
static PREVIEWS_DIR: OnceLock<PathBuf> = OnceLock::new();

pub(crate) fn initialize_cache(app: &tauri::AppHandle) {
    if let Ok(dir) = previews_dir(app) {
        let _ = PREVIEWS_DIR.set(dir);
    }
}

pub(crate) fn remove_source_preview(source: &Path) {
    let Some(dir) = PREVIEWS_DIR.get().filter(|dir| library::is_managed_directory(dir)) else { return; };
    if let Ok(poster) = cache_path_in(dir, source) {
        let _ = fs::remove_file(poster.with_extension("json"));
        let _ = fs::remove_file(poster);
    }
}

pub(crate) fn prune_previews(items: &[Value]) {
    let Some(dir) = PREVIEWS_DIR.get().filter(|dir| library::is_managed_directory(dir)) else { return; };
    let live: HashSet<_> = items.iter()
        .flat_map(|item| library::paths(&item["data"]))
        .filter_map(|source| cache_path_in(dir, &source).ok())
        .collect();
    if let Ok(mut state) = thumbnails().lock() {
        state.pending.retain(|poster| live.contains(poster));
        state.failures.retain(|poster, _| live.contains(poster));
        state.queue.retain(|(_, poster)| live.contains(poster));
    }
    let Ok(entries) = fs::read_dir(dir) else { return; };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_cached = path.extension().is_some_and(|ext| ext == "png" || ext == "json")
            && path.file_stem().and_then(|stem| stem.to_str()).is_some_and(|stem| {
                !stem.is_empty() && stem.len() <= 16 && stem.bytes().all(|byte| byte.is_ascii_hexdigit())
            });
        if is_cached && !live.contains(&path.with_extension("png")) {
            let _ = fs::remove_file(path);
        }
    }
}

struct StagedPoster(PathBuf);

impl Drop for StagedPoster {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn cache_path_in(dir: &Path, path: &Path) -> Result<PathBuf, String> {
    use std::hash::{Hash, Hasher};
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hash);
    meta.len().hash(&mut hash);
    meta.modified().ok().hash(&mut hash);
    Ok(dir.join(format!("{:x}.png", hash.finish())))
}
fn cache_path(app: &tauri::AppHandle, path: &Path) -> Result<PathBuf, String> {
    let dir = previews_dir(app)?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    cache_path_in(&dir, path)
}

#[derive(Default)]
struct Thumbnails {
    /// Cache versions already requested this session (failures are not retried in a loop).
    pending: HashSet<PathBuf>,
    failures: HashMap<PathBuf, u8>,
    queue: std::collections::VecDeque<(PathBuf, PathBuf)>,
    working: bool,
}
impl Thumbnails {
    fn request(&mut self, poster: &Path) -> bool {
        self.failures.get(poster).copied().unwrap_or_default() < MAX_THUMBNAIL_ATTEMPTS
            && self.pending.insert(poster.to_owned())
    }

    fn complete(&mut self, poster: PathBuf, success: bool) {
        if self.pending.remove(&poster) {
            if success {
                self.failures.remove(&poster);
            } else {
                *self.failures.entry(poster).or_default() += 1;
            }
        }
    }
}

const MAX_THUMBNAIL_ATTEMPTS: u8 = 3;
static THUMBNAILS: OnceLock<Mutex<Thumbnails>> = OnceLock::new();
fn thumbnails() -> &'static Mutex<Thumbnails> {
    THUMBNAILS.get_or_init(|| Mutex::new(Thumbnails::default()))
}
/// Adds `thumb` (a bounded 480x320 copy) to image cards so the shelf never decodes
/// full-resolution screenshots when it opens or switches tabs. Cards without a cached
/// thumbnail keep the full image and are queued for one background worker.
pub(crate) fn attach_thumbnails(app: &tauri::AppHandle, items: &mut [Value]) {
    let Ok(dir) = previews_dir(app) else { return; };
    let mut missing = Vec::new();
    {
        let Ok(mut state) = thumbnails().lock() else { return; };
        let mut attach = |data: &mut Value| {
            let Some(source) = data["imageId"].as_str().map(PathBuf::from) else { return; };
            let Ok(poster) = cache_path_in(&dir, &source) else { return; };
            if poster.is_file() && poster.with_extension("json").is_file() {
                data["thumb"] = json!(poster);
            } else if state.request(&poster) {
                missing.push((source, poster));
            }
        };
        for item in items.iter_mut() {
            let data = &mut item["data"];
            if data["kind"] == "image" {
                attach(data);
            } else if data["kind"] == "image-collection" {
                if let Some(images) = data["images"].as_array_mut() {
                    images.iter_mut().for_each(&mut attach);
                }
            }
        }
    }
    queue_thumbnails(app, missing);
}
/// Generates card thumbnails one at a time, off the open path. Once the batch is done the
/// library revision changes so the next snapshot carries `thumb`.
fn queue_thumbnails(app: &tauri::AppHandle, sources: Vec<(PathBuf, PathBuf)>) {
    if sources.is_empty() {
        return;
    }
    let Ok(mut state) = thumbnails().lock() else { return; };
    state.queue.extend(sources);
    if state.working {
        return;
    }
    state.working = true;
    drop(state);
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("whispera-library-thumbs".into())
        .spawn(move || {
            let mut generated = false;
            loop {
                let next = match thumbnails().lock() {
                    Ok(mut state) => {
                        if !app.state::<library::Library>().is_open_requested() {
                            while let Some((_, poster)) = state.queue.pop_front() {
                                state.pending.remove(&poster);
                            }
                        }
                        match state.queue.pop_front() {
                            Some(next) => next,
                            None => {
                                state.working = false;
                                break;
                            }
                        }
                    },
                    Err(_) => break,
                };
                let (source, poster) = next;
                let success = !is_video(&source) && info(&app, &source).is_ok();
                generated |= success;
                if let Ok(mut state) = thumbnails().lock() {
                    state.complete(poster, success);
                }
            }
            if generated {
                library::thumbnails_ready(&app);
            }
        });
    if spawned.is_err() {
        if let Ok(mut state) = thumbnails().lock() {
            while let Some((_, poster)) = state.queue.pop_front() {
                state.pending.remove(&poster);
            }
            state.working = false;
        }
    }
}
pub(crate) fn info(app: &tauri::AppHandle, path: &Path) -> Result<Value, String> {
    authorized(app, path)?;
    let poster = cache_path(app, path)?;
    let metadata = poster.with_extension("json");
    let cached = || -> Result<Option<Value>, String> {
        let _live = check_authorized(app, path)?;
        let Some(value) = fs::read(&metadata).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .filter(|_| poster.is_file()) else { return Ok(None); };
        if is_video(path) {
            app.asset_protocol_scope().allow_file(&poster).map_err(|e| e.to_string())?;
        }
        Ok(Some(value))
    };
    if let Some(result) = cached()? {
        return Ok(result);
    }
    let _permit = acquire_preview(poster.clone())?;
    if let Some(result) = cached()? {
        return Ok(result);
    }
    let temp = StagedPoster(poster.with_file_name(format!(".preview-{}.png", uuid::Uuid::new_v4())));
    let result = if !is_video(path) {
            let mut reader = image::ImageReader::open(path).map_err(|e| e.to_string())?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(16384);
            limits.max_image_height = Some(16384);
            limits.max_alloc = Some(160_000_000);
            reader.limits(limits);
            reader
                .decode()
                .map_err(|e| e.to_string())?
                .thumbnail(480, 320)
                .save(&temp.0)
                .map_err(|e| e.to_string())?;
            json!({"previewPath":poster,"video":false})
    } else {
        // FFmpeg is already shipped for recording. Extract one bounded frame, not the whole movie.
        let mut command = Command::new(crate::screen::ffmpeg(app)?);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command
            .args(["-hide_banner", "-nostdin", "-y", "-i"])
            .arg(path)
            .args([
                "-frames:v",
                "1",
                "-vf",
                "scale=480:320:force_original_aspect_ratio=decrease",
                "-threads",
                "1",
            ])
            .arg(&temp.0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let started = std::time::Instant::now();
        while child.try_wait().map_err(|e| e.to_string())?.is_none() {
            if started.elapsed().as_secs() >= 10 {
                let _ = child.kill();
                let _ = child.wait();
                return Err("La miniatura del video excedio el tiempo limite".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let output = child.wait_with_output().map_err(|e| e.to_string())?;
        if !output.status.success() || !temp.0.exists() {
            return Err("No se pudo generar la miniatura del video".into());
        }
        json!({"previewPath":poster,"duration":duration(&String::from_utf8_lossy(&output.stderr)),"video":true})
    };
    // Publish under the same authorization lock the row writer updates before
    // pruning. An in-flight decoder cannot recreate a removed item's poster.
    let _live = check_authorized(app, path)?;
    if cache_path_in(poster.parent().ok_or("Carpeta de miniaturas invalida")?, path)? != poster {
        return Err("El archivo cambio mientras se generaba su miniatura".into());
    }
    fs::rename(&temp.0, &poster).map_err(|e| e.to_string())?;
    write_atomic(&metadata, &serde_json::to_vec(&result).map_err(|e| e.to_string())?)?;
    if is_video(path) {
        app.asset_protocol_scope().allow_file(&poster).map_err(|e| e.to_string())?;
    }
    Ok(result)
}
#[tauri::command]
pub async fn library_media_info(app: tauri::AppHandle, window: tauri::WebviewWindow, path: String) -> Result<Value, String> {
    library::require_library_view(&window)?;
    tauri::async_runtime::spawn_blocking(move || info(&app, Path::new(&path)))
        .await
        .map_err(|e| e.to_string())?
}
pub(crate) fn drag_image(app: &tauri::AppHandle, path: &Path) -> Result<Vec<u8>, String> {
    let value = info(app, path)?;
    let path = Path::new(value["previewPath"].as_str().ok_or("Sin miniatura")?);
    let image = image::open(path)
        .map_err(|e| e.to_string())?
        .thumbnail(176, 128)
        .to_rgba8();
    let tile = drag_tile(&image);
    let mut bytes = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(tile)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(bytes.into_inner())
}
fn drag_tile(image: &image::RgbaImage) -> image::RgbaImage {
    let mut tile = image::RgbaImage::new(image.width() + 20, image.height() + 20);
    let radius = 6f64
        .min(image.width() as f64 / 2.)
        .min(image.height() as f64 / 2.);
    let distance = |x: f64, y: f64| {
        let dx = (x - image.width() as f64 / 2.).abs() - (image.width() as f64 / 2. - radius);
        let dy = (y - image.height() as f64 / 2.).abs() - (image.height() as f64 / 2. - radius);
        dx.max(0.).hypot(dy.max(0.)) + dx.max(dy).min(0.) - radius
    };
    for (x, y, pixel) in tile.enumerate_pixels_mut() {
        let shadow = distance(x as f64 - 10., y as f64 - 12.).max(0.);
        pixel.0 = [0, 0, 0, (40. * (-shadow / 2.).exp()) as u8];
    }
    for (x, y, pixel) in image.enumerate_pixels() {
        let mut color = *pixel;
        color.0[3] = (color.0[3] as f64
            * (0.5 - distance(x as f64 + 0.5, y as f64 + 0.5)).clamp(0., 1.))
            as u8;
        tile.put_pixel(x + 10, y + 10, color);
    }
    tile
}
pub(crate) fn open(app: &tauri::AppHandle, id: &str, mode: &str) -> Result<(), String> {
    if mode != "canvas" {
        return Err("Vista invalida".into());
    }
    if !library::rows(&app.state::<Store>())?.iter().any(|item| item["id"] == id) {
        return Err("Elemento inexistente".into());
    }
    // Non-image cards open an empty composition; the renderer offers library images.
    let label = format!("media-{mode}-{}", uuid::Uuid::new_v4());
    let (width, height): (f64, f64) = (1040., 720.);
    let window = WebviewWindowBuilder::new(
        app,
        &label,
        WebviewUrl::App(format!("library/media.html?mode={mode}&id={id}").into()),
    )
    .title("Whispera")
    .inner_size(width, height)
    .decorations(false)
    .transparent(true)
    .shadow(false)
    .always_on_top(false)
    .skip_taskbar(true)
    .resizable(false)
    .focused(true)
    .visible(false)
    .build()
    .map_err(|e| e.to_string())?;
    crate::floating_window::apply(&window)?;
    if let Some(monitor) = window.current_monitor().map_err(|e| e.to_string())? {
        let area = monitor.work_area();
        let scale = monitor.scale_factor();
        let width = width.min((area.size.width as f64 / scale - 36.).max(240.));
        let height = height.min((area.size.height as f64 / scale - 36.).max(200.));
        window
            .set_size(tauri::LogicalSize::new(width, height))
            .map_err(|e| e.to_string())?;
        let (x, y) = (
            area.position.x as f64 + (area.size.width as f64 - width * scale) / 2.,
            area.position.y as f64 + (area.size.height as f64 - height * scale) / 2.,
        );
        window
            .set_position(tauri::PhysicalPosition::new(x as i32, y as i32))
            .map_err(|e| e.to_string())?;
    }
    watch_first_show(app, label);
    Ok(())
}
/// The editor shows itself once its page committed its region. A page that never gets
/// there (slow load under low RAM, a throttled first frame) used to leave an invisible
/// window: after this long it is shown anyway, so a click always opens something.
const MEDIA_SHOW_FALLBACK: std::time::Duration = std::time::Duration::from_secs(3);
fn watch_first_show(app: &tauri::AppHandle, label: String) {
    let app = app.clone();
    let _ = std::thread::Builder::new()
        .name("whispera-media-show".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            std::thread::sleep(MEDIA_SHOW_FALLBACK);
            let Some(window) = app.get_webview_window(&label) else { return; };
            if !window.is_visible().unwrap_or(true) && window.show().is_ok() {
                let _ = window.set_focus();
                let _ = app.state::<Store>().event("Vista de imagen: la página tardó en responder; se mostró igual");
            }
        });
}
#[tauri::command]
pub async fn library_media_open(
    app: tauri::AppHandle,
    id: String,
    mode: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || open(&app, &id, &mode))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
pub fn library_media_window(window: tauri::WebviewWindow, action: String) -> Result<(), String> {
    if !window.label().starts_with("media-canvas-") {
        return Err("Ventana invalida".into());
    }
    match action.as_str() {
        "show" => window.show(),
        "close" => window.close(),
        "drag" => window.start_dragging(),
        _ => return Err("Accion invalida".into()),
    }
    .map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn library_media_save(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    id: String,
) -> Result<Option<String>, String> {
    library::require_library_view(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        use tauri_plugin_dialog::DialogExt;
        let item = library::rows(&app.state::<Store>())?
            .into_iter()
            .find(|i| i["id"] == id)
            .ok_or("Elemento inexistente")?;
        let source = library::paths(&item["data"])
            .into_iter()
            .next()
            .ok_or("Archivo inexistente")?;
        authorized(&app, &source)?;
        // Owned by the calling panel: an unowned dialog opens behind the always-on-top
        // clipboard panel and saving a video looked like it did nothing.
        let picked = app
            .dialog()
            .file()
            .set_parent(&window)
            .set_file_name(source.file_name().unwrap_or_default().to_string_lossy())
            .blocking_save_file();
        if let Some(picked) = picked {
            let target = picked.into_path().map_err(|e| e.to_string())?;
            save_original_copy(&source, &target)?;
            return Ok(Some(target.to_string_lossy().into_owned()));
        }
        Ok(None)
    })
    .await
    .map_err(|e| e.to_string())?
}
fn save_original_copy(source: &Path, target: &Path) -> Result<(), String> {
    if !source.is_file(){return Err("El archivo original ya no existe".into());}
    // A differently cased Windows path or a symbolic link can still name the
    // original file. Never open that file for writing over itself.
    let same = source == target || fs::canonicalize(source).is_ok_and(|source|
        fs::canonicalize(target).is_ok_and(|target| source == target));
    if same { return Ok(()); }
    let temporary=target.parent().unwrap_or(Path::new(".")).join(format!(".whispera-save-{}.tmp",uuid::Uuid::new_v4()));
    let mut created=false;
    let result=(|| {
        let mut input=fs::File::open(source).map_err(|e|e.to_string())?;
        let mut output=fs::OpenOptions::new().write(true).create_new(true).open(&temporary).map_err(|e|e.to_string())?;
        created=true;
        std::io::copy(&mut input,&mut output).map_err(|e|e.to_string())?;
        output.sync_all().map_err(|e|e.to_string())?;
        drop(output);drop(input);
        // Replacing the directory entry after a complete copy also preserves
        // the original if the user chose a different hard link to the same file.
        fs::rename(&temporary,target).map_err(|e|e.to_string())
    })();
    if created{let _=fs::remove_file(&temporary);}
    result
}
#[cfg(test)]
mod save_original_tests {
    use super::*;
    #[test]
    fn save_as_preserves_original_bytes_and_reports_destination_errors() {
        let root=std::env::temp_dir().join(format!("whispera-save-{}",uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();let source=root.join("captura original.png");let target=root.join("captura á ñ.png");
        let original=b"synthetic image bytes";fs::write(&source,original).unwrap();
        save_original_copy(&source,&source).unwrap();assert_eq!(fs::read(&source).unwrap(),original);
        save_original_copy(&source,&target).unwrap();assert_eq!(fs::read(&source).unwrap(),original);assert_eq!(fs::read(&target).unwrap(),original);
        fs::write(&target,b"old destination").unwrap();save_original_copy(&source,&target).unwrap();assert_eq!(fs::read(&target).unwrap(),original);
        let linked=root.join("linked.png");fs::hard_link(&source,&linked).unwrap();save_original_copy(&source,&linked).unwrap();assert_eq!(fs::read(&source).unwrap(),original);assert_eq!(fs::read(&linked).unwrap(),original);
        assert!(save_original_copy(&source,&root.join("missing/output.png")).is_err());assert_eq!(fs::read(&source).unwrap(),original);
        #[cfg(windows)] {save_original_copy(&source,&root.join("CAPTURA ORIGINAL.PNG")).unwrap();assert_eq!(fs::read(&source).unwrap(),original);}
        fs::remove_dir_all(root).unwrap();
    }
}
#[tauri::command]
pub async fn library_media_export(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    png: String,
) -> Result<String, String> {
    if !window.label().starts_with("media-canvas-") {
        return Err("Exportacion solo desde el lienzo".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        if png.len() > 60_000_000 {
            return Err("Imagen demasiado grande".into());
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(
                png.strip_prefix("data:image/png;base64,")
                    .ok_or("PNG invalido")?,
            )
            .map_err(|_| "PNG invalido")?;
        let mut reader =
            image::ImageReader::with_format(Cursor::new(&bytes), image::ImageFormat::Png);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(160_000_000);
        reader.limits(limits);
        let image = reader.decode().map_err(|e| e.to_string())?;
        if image.width() as u64 * image.height() as u64 > 40_000_000 {
            return Err("Lienzo demasiado grande".into());
        }
        let dir = app
            .path()
            .app_data_dir()
            .map_err(|e| e.to_string())?
            .join("compositions");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join(format!("Whispera-{}.png", uuid::Uuid::new_v4()));
        fs::write(&path, bytes).map_err(|e| e.to_string())?;
        library::remember_file(&app.state::<Store>(), &path)?;
        let _ = tauri::Emitter::emit(&app, "library-changed", ());
        use tauri_plugin_clipboard_manager::ClipboardExt;
        app.clipboard()
            .write_image(&tauri::image::Image::new_owned(
                image.to_rgba8().into_raw(),
                image.width(),
                image.height(),
            ))
            .map_err(|e| e.to_string())?;
        library::suppress_clipboard(&app);
        Ok(path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_thumbnails_retry_without_overlapping_or_repeating_forever() {
        let mut queue = Thumbnails::default();
        let poster = PathBuf::from("preview.png");
        for _ in 0..MAX_THUMBNAIL_ATTEMPTS {
            assert!(queue.request(&poster));
            assert!(!queue.request(&poster));
            queue.complete(poster.clone(), false);
        }
        assert!(!queue.request(&poster));
    }

    #[test]
    fn image_scheme_decodes_one_absolute_source_for_original_and_thumbnail() {
        let (encoded, local) = if cfg!(windows) {
            ("C%3A%5CPruebas%5Ca%20%26%20%C3%B1.png", "C:\\Pruebas\\a & \u{00f1}.png")
        } else {
            ("%2FPruebas%2Fa%20%26%20%C3%B1.png", "/Pruebas/a & \u{00f1}.png")
        };
        assert_eq!(decode_image_request(&format!("/{encoded}")), Some((local.into(), false)));
        assert_eq!(decode_image_request(&format!("/thumbnail%3A{encoded}")), Some((local.into(), true)));
        assert!(decode_image_request("/relative.png").is_none());
        assert!(decode_image_request(&format!("/{encoded}&file=otro.png")).is_none());
    }
    #[test]
    fn parse_video_duration() {
        assert_eq!(duration("Duration: 01:02:03.45, start"), Some(3723.45));
        assert_eq!(duration("Duration: N/A, start"), None);
    }
    #[test]
    fn video_extensions_are_case_insensitive() {
        assert!(is_video(Path::new("x.MP4")));
        assert!(!is_video(Path::new("x.png")));
    }
    #[test]
    fn drag_preview_has_round_transparent_corners_and_keeps_content() {
        let image = image::RgbaImage::from_pixel(32, 24, image::Rgba([120, 40, 80, 255]));
        let tile = drag_tile(&image);
        assert_eq!(tile.dimensions(), (52, 44));
        assert_eq!(tile.get_pixel(10, 10).0[3], 0);
        assert_eq!(tile.get_pixel(26, 22).0, [120, 40, 80, 255]);
        assert_eq!(tile.get_pixel(0, 0).0[3], 0);
    }
}
