use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs,
    io::{self, BufRead, BufReader},
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};
use tauri::{ipc::Channel, AppHandle, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    Mp4, Mov, Mkv, Webm, Mp3, Wav, Flac, M4a, Ogg,
}

impl OutputFormat {
    fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4", Self::Mov => "mov", Self::Mkv => "mkv", Self::Webm => "webm",
            Self::Mp3 => "mp3", Self::Wav => "wav", Self::Flac => "flac", Self::M4a => "m4a", Self::Ogg => "ogg",
        }
    }

    fn video(self) -> bool {
        matches!(self, Self::Mp4 | Self::Mov | Self::Mkv | Self::Webm)
    }

    fn encoding(self) -> &'static [&'static str] {
        match self {
            Self::Mp4 | Self::Mov => &["-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p",
                "-vf", "pad=ceil(iw/2)*2:ceil(ih/2)*2", "-c:a", "aac", "-movflags", "+faststart"],
            Self::Mkv => &["-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p",
                "-vf", "pad=ceil(iw/2)*2:ceil(ih/2)*2", "-c:a", "aac", "-f", "matroska"],
            Self::Webm => &["-c:v", "libvpx-vp9", "-deadline", "good", "-cpu-used", "4", "-c:a", "libopus"],
            Self::Mp3 => &["-c:a", "libmp3lame", "-q:a", "2"],
            Self::Wav => &["-c:a", "pcm_s16le"],
            Self::Flac => &["-c:a", "flac"],
            Self::M4a => &["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"],
            Self::Ogg => &["-c:a", "libvorbis", "-q:a", "5"],
        }
    }
}

#[derive(Default)]
pub struct Converter(Mutex<Jobs>);

#[derive(Default)]
struct Jobs {
    active: Option<(Uuid, Arc<AtomicBool>)>,
    last_output: Option<(Uuid, PathBuf)>,
}

struct Permit<'a> {
    state: &'a Converter,
    job: Uuid,
    cancelled: Arc<AtomicBool>,
}

impl Converter {
    fn start(&self, job: Uuid) -> Result<Permit<'_>, String> {
        let mut jobs = self.0.lock().map_err(|_| "Conversión no disponible")?;
        if jobs.active.is_some() {
            return Err("Ya hay una conversión en curso.".into());
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        jobs.active = Some((job, cancelled.clone()));
        Ok(Permit { state: self, job, cancelled })
    }

    fn cancel(&self, job: Uuid) -> Result<bool, String> {
        let jobs = self.0.lock().map_err(|_| "Conversión no disponible")?;
        if let Some((id, flag)) = &jobs.active {
            if *id == job {
                flag.store(true, Ordering::Relaxed);
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        if let Ok(mut jobs) = self.state.0.lock() {
            if jobs.active.as_ref().is_some_and(|(id, _)| *id == self.job) {
                jobs.active = None;
            }
        }
    }
}

#[derive(Clone, Serialize)]
pub struct Progress {
    percent: Option<u8>,
}

#[derive(Serialize)]
pub struct ConvertedFile {
    filename: String,
    folder: String,
}

fn main_window(window: &WebviewWindow) -> Result<(), String> {
    if window.label() == "main" { Ok(()) } else { Err("La conversión se abre desde Configuración.".into()) }
}

#[tauri::command]
pub async fn convert_file(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, Converter>,
    job_id: String,
    path: String,
    format: OutputFormat,
    on_progress: Channel<Progress>,
) -> Result<Option<ConvertedFile>, String> {
    main_window(&window)?;
    let job = Uuid::parse_str(&job_id).map_err(|_| "Conversión no válida")?;
    let permit = state.start(job)?;
    let _work = crate::updates::work(&app)?;
    let binary = crate::screen::ffmpeg(&app)?;
    let (input, demuxer, stem) = tauri::async_runtime::spawn_blocking(move || input_file(Path::new(&path)))
        .await.map_err(|e| e.to_string())??;

    // The directory is granted by the native picker, never by an IPC path argument.
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let mut picker = app.dialog().file().set_title("Elegir carpeta de destino").set_parent(&window);
    if let Some(parent) = input.parent() {
        picker = picker.set_directory(display_directory(parent));
    }
    picker.pick_folder(move |path| { let _ = sender.send(path); });
    let Some(selected) = receiver.await.map_err(|_| "No se pudo abrir el selector de carpetas.")? else {
        return Ok(None);
    };
    let directory = selected.into_path().map_err(|_| "Elegí una carpeta de este equipo.")?;
    let cancelled = permit.cancelled.clone();
    let worker_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let directory = output_directory(&directory)?;
        let scratch = Scratch::new(&directory)?;
        let temporary_file = scratch.0.join(format!("media.{}", format.extension()));
        let args = ffmpeg_args(&input, demuxer, format, &temporary_file);
        let _ = on_progress.send(Progress { percent: None });

        if !run_conversion(&binary, &args, format, &cancelled, |percent| {
            let _ = on_progress.send(Progress { percent: Some(percent) });
        })? {
            return Ok(None);
        }

        use tauri::Manager;
        let state = worker_app.state::<Converter>();
        let mut jobs = state.0.lock().map_err(|_| "Conversión no disponible")?;
        if cancelled.load(Ordering::Relaxed) { return Ok(None); }
        let output = publish_output(&directory, &temporary_file, &stem, format)?;
        let filename = output.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let folder = display_directory(&directory);
        jobs.last_output = Some((job, directory));
        jobs.active = None;
        Ok(Some(ConvertedFile { filename, folder }))
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn cancel_file_conversion(window: WebviewWindow, state: State<'_, Converter>, job_id: String) -> Result<bool, String> {
    main_window(&window)?;
    let job = Uuid::parse_str(&job_id).map_err(|_| "Conversión no válida")?;
    state.cancel(job)
}

#[tauri::command]
pub fn reveal_file_conversion(window: WebviewWindow, state: State<'_, Converter>, job_id: String) -> Result<(), String> {
    main_window(&window)?;
    let job = Uuid::parse_str(&job_id).map_err(|_| "Conversión no válida")?;
    let jobs = state.0.lock().map_err(|_| "Conversión no disponible")?;
    let directory = jobs.last_output.as_ref().filter(|(id, _)| *id == job)
        .map(|(_, directory)| directory).ok_or("La carpeta de esta conversión ya no está disponible.")?;
    let directory = output_directory(directory)?;
    crate::platform::open_directory(Path::new(&display_directory(&directory)))
}

fn display_directory(directory: &Path) -> String {
    let directory = directory.to_string_lossy();
    #[cfg(windows)]
    if let Some(path) = directory.strip_prefix(r"\\?\") {
        return path.to_owned();
    }
    directory.into_owned()
}

fn local_absolute(path: &Path) -> bool {
    if !path.is_absolute() { return false; }
    path.components().all(|part| match part {
        Component::ParentDir => false,
        #[cfg(windows)]
        Component::Prefix(prefix) => matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)),
        #[cfg(windows)]
        Component::Normal(name) => !name.to_string_lossy().contains(':'),
        _ => true,
    })
}

fn input_file(path: &Path) -> Result<(PathBuf, &'static str, String), String> {
    if !local_absolute(path) { return Err("Elegí un archivo de este equipo.".into()); }
    let input = fs::canonicalize(path).map_err(|_| "No se pudo abrir el archivo de origen.")?;
    if !local_absolute(&input) || !input.is_file() {
        return Err("Elegí un archivo de audio o video válido.".into());
    }
    let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or_default().to_ascii_lowercase();
    let demuxer = match extension.as_str() {
        "mp4" | "mov" | "m4a" => "mov",
        "mkv" | "webm" => "matroska",
        "avi" => "avi", "mpeg" | "mpg" => "mpeg",
        "wav" => "wav", "mp3" | "mpga" => "mp3",
        "ogg" | "opus" => "ogg", "flac" => "flac", "aac" => "aac", "wma" => "asf",
        _ => return Err("El formato de origen no es compatible.".into()),
    };
    let stem: String = path.file_stem().unwrap_or_default().to_string_lossy().chars().take(110)
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    let stem = stem.trim_matches([' ', '.']);
    Ok((input, demuxer, if stem.is_empty() { "Archivo".into() } else { stem.into() }))
}

fn output_directory(path: &Path) -> Result<PathBuf, String> {
    if !local_absolute(path) { return Err("Elegí una carpeta de este equipo.".into()); }
    let path = fs::canonicalize(path).map_err(|_| "La carpeta de destino ya no existe.")?;
    if !local_absolute(&path) || !path.is_dir() {
        return Err("La carpeta de destino no está disponible.".into());
    }
    Ok(path)
}

struct Scratch(PathBuf);
impl Scratch {
    fn new(directory: &Path) -> Result<Self, String> {
        let scratch = directory.join(format!(".whispera-{}", Uuid::new_v4()));
        fs::create_dir(&scratch).map_err(|_| "No se pudo escribir en la carpeta de destino.")?;
        Ok(Self(scratch))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

fn ffmpeg_args(input: &Path, demuxer: &str, format: OutputFormat, output: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-hide_banner", "-nostdin", "-nostats", "-n", "-loglevel", "info",
        "-protocol_whitelist", "file", "-f", demuxer].into_iter().map(Into::into).collect();
    if demuxer == "mov" {
        args.extend(["-enable_drefs", "0"].into_iter().map(OsString::from));
    }
    args.push("-i".into());
    args.push(input.into());
    let streams: &[&str] = if format.video() {
        &["-map", "0:V:0", "-map", "0:a:0?"]
    } else {
        &["-map", "0:a:0", "-vn"]
    };
    args.extend(streams.iter().chain(format.encoding()).map(OsString::from));
    args.extend(["-map_metadata", "-1", "-map_chapters", "-1", "-progress", "pipe:1"].into_iter().map(OsString::from));
    args.push(output.into());
    args
}

fn timestamp(value: &str) -> Option<f64> {
    let (hours, rest) = value.split_once(':')?;
    let (minutes, seconds) = rest.split_once(':')?;
    if hours.starts_with('-') { return None; }
    let time = hours.parse::<f64>().ok()? * 3600.0
        + minutes.parse::<f64>().ok()? * 60.0 + seconds.parse::<f64>().ok()?;
    time.is_finite().then_some(time)
}

fn run_conversion(
    binary: &Path,
    args: &[OsString],
    format: OutputFormat,
    cancelled: &AtomicBool,
    mut on_progress: impl FnMut(u8),
) -> Result<bool, String> {
    if cancelled.load(Ordering::Relaxed) { return Ok(false); }
    let mut child = crate::screen::command(binary).args(args).stdin(Stdio::null())
        .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()
        .map_err(|_| "No se pudo iniciar el motor de conversión.")?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let observed = Mutex::new((None::<f64>, None::<f64>, String::new()));

    let exit = thread::scope(|scope| {
        scope.spawn(|| {
            for line in BufReader::new(stdout).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line);
                let time = line.trim().strip_prefix("out_time_us=")
                    .and_then(|us| us.parse::<u64>().ok()).map(|us| us as f64 / 1_000_000.0)
                    .or_else(|| line.trim().strip_prefix("out_time=").and_then(timestamp));
                if let Some(time) = time {
                    let mut data = observed.lock().unwrap_or_else(|e| e.into_inner());
                    data.1 = Some(data.1.unwrap_or(0.0).max(time));
                }
            }
        });
        scope.spawn(|| {
            for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line);
                let line = line.trim();
                let mut data = observed.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(duration) = line.strip_prefix("Duration: ").and_then(|s| s.split(',').next()).and_then(timestamp) {
                    data.0 = data.0.or(Some(duration)).filter(|seconds| *seconds > 0.0);
                }
                if line.contains("matches no streams") || line.contains("No space left on device")
                    || line.contains("Invalid data found when processing input") {
                    data.2 = line.chars().take(220).collect();
                }
            }
        });

        let mut last = None;
        loop {
            if cancelled.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                break Ok(None);
            }
            let percent = {
                let data = observed.lock().unwrap_or_else(|e| e.into_inner());
                data.0.zip(data.1).map(|(duration, time)| ((time / duration) * 100.0).floor().clamp(0.0, 99.0) as u8)
            };
            if let Some(percent) = percent.filter(|percent| Some(*percent) > last) {
                on_progress(percent);
                last = Some(percent);
            }
            match child.try_wait() {
                Ok(Some(exit)) => break Ok(Some(exit)),
                Ok(None) => thread::sleep(Duration::from_millis(70)),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(error);
                }
            }
        }
    }).map_err(|_| "No se pudo controlar el motor de conversión.")?;

    match exit {
        None => Ok(false),
        Some(_) if cancelled.load(Ordering::Relaxed) => Ok(false),
        Some(exit) if exit.success() => Ok(true),
        Some(_) => {
            let diagnostic = observed.into_inner().unwrap_or_else(|e| e.into_inner()).2;
            if diagnostic.contains("matches no streams") {
                return Err(if format.video() { "El archivo no contiene una pista de video." } else { "El archivo no contiene una pista de audio." }.into());
            }
            if diagnostic.contains("No space left") { return Err("No hay espacio suficiente en la carpeta de destino.".into()); }
            if diagnostic.contains("Invalid data found") { return Err("No se pudo leer el archivo de origen. Puede estar dañado.".into()); }
            Err("No se pudo convertir el archivo. Revisá que se pueda reproducir o probá otro formato.".into())
        }
    }
}

fn publish_output(directory: &Path, temporary: &Path, stem: &str, format: OutputFormat) -> Result<PathBuf, String> {
    if stem.is_empty() || stem == "." || stem == ".." || stem.contains(['/', '\\', ':']) {
        return Err("El nombre del archivo de salida no es válido.".into());
    }
    let parent = temporary.parent().ok_or("No se encontró la conversión temporal.")?;
    if parent.parent() != Some(directory) || output_directory(directory)? != directory
        || fs::canonicalize(parent).ok().as_deref() != Some(parent)
        || !fs::symlink_metadata(temporary).is_ok_and(|meta| meta.is_file() && meta.len() > 0) {
        return Err("No se pudo verificar el archivo convertido o su carpeta de destino.".into());
    }
    for index in 1..=999 {
        let name = if index == 1 { format!("{stem}.{}", format.extension()) }
            else { format!("{stem} ({index}).{}", format.extension()) };
        let destination = directory.join(name);
        match move_without_replacing(temporary, &destination) {
            Ok(()) => return Ok(destination),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err("No se pudo guardar el archivo en la carpeta elegida.".into()),
        }
    }
    Err("No hay un nombre disponible en la carpeta elegida.".into())
}

#[cfg(windows)]
fn move_without_replacing(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{core::PCWSTR, Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS}};
    let source: Vec<u16> = source.as_os_str().encode_wide().chain([0]).collect();
    let destination: Vec<u16> = destination.as_os_str().encode_wide().chain([0]).collect();
    let result = unsafe { MoveFileExW(PCWSTR(source.as_ptr()), PCWSTR(destination.as_ptr()), MOVE_FILE_FLAGS(0)) };
    result.map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))
}

#[cfg(target_os = "macos")]
fn move_without_replacing(source: &Path, destination: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    // Darwin's exclusive rename publishes on the same volume without clobbering an existing name.
    unsafe extern "C" {
        fn renamex_np(from: *const std::ffi::c_char, to: *const std::ffi::c_char, flags: u32) -> std::ffi::c_int;
    }
    let source = CString::new(source.as_os_str().as_bytes())?;
    let destination = CString::new(destination.as_os_str().as_bytes())?;
    const RENAME_EXCL: u32 = 0x00000004;
    if unsafe { renamex_np(source.as_ptr(), destination.as_ptr(), RENAME_EXCL) } == 0 { Ok(()) }
    else { Err(io::Error::last_os_error()) }
}

#[cfg(target_os = "linux")]
fn move_without_replacing(source: &Path, destination: &Path) -> io::Result<()> {
    use std::{ffi::{c_char, c_int, CString}, os::unix::ffi::OsStrExt};
    unsafe extern "C" {
        fn renameat2(from_dir: c_int, from: *const c_char, to_dir: c_int, to: *const c_char, flags: u32) -> c_int;
    }
    const AT_FDCWD: c_int = -100;
    const RENAME_NOREPLACE: u32 = 1;
    let source = CString::new(source.as_os_str().as_bytes())?;
    let destination = CString::new(destination.as_os_str().as_bytes())?;
    if unsafe { renameat2(AT_FDCWD, source.as_ptr(), AT_FDCWD, destination.as_ptr(), RENAME_NOREPLACE) } == 0 { Ok(()) }
    else { Err(io::Error::last_os_error()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_directory() -> Scratch {
        Scratch::new(&fs::canonicalize(std::env::temp_dir()).unwrap()).unwrap()
    }

    #[test]
    fn accepts_local_media_and_rejects_traversal_directories_and_playlists() {
        let root = test_directory();
        let source = root.0.join("voz & notas.M4A");
        fs::write(&source, b"input").unwrap();
        assert_eq!(input_file(&source).unwrap().1, "mov");
        assert!(input_file(Path::new("relative.mp4")).is_err());
        let raw = display_directory(&root.0);
        assert!(input_file(Path::new(&format!("{raw}/../archivo.mp4"))).is_err());
        assert!(input_file(&root.0).is_err());
        let playlist = root.0.join("stream.m3u8");
        fs::write(&playlist, b"#EXTM3U").unwrap();
        assert!(input_file(&playlist).is_err());
        assert!(output_directory(&source).is_err());
        assert!(output_directory(Path::new(&format!("{raw}/.."))).is_err());
        #[cfg(windows)]
        assert!(!local_absolute(Path::new(r"\\server\share\archivo.mp4")));
    }

    #[test]
    fn ffmpeg_arguments_pin_local_input_and_select_the_right_streams() {
        let input = Path::new("my folder/pista & -y.mp4");
        let output = Path::new("my output/converted.mp3");
        let args = ffmpeg_args(input, "mov", OutputFormat::Mp3, output);
        assert!(args.windows(2).any(|pair| pair == ["-protocol_whitelist", "file"]));
        assert!(args.windows(2).any(|pair| pair == ["-f", "mov"]));
        let index = args.iter().position(|arg| arg == "-i").unwrap();
        assert_eq!(args[index + 1], input.as_os_str());
        assert!(args.windows(2).any(|pair| pair == ["-map", "0:a:0"]));
        assert_eq!(args.last().unwrap(), output.as_os_str());
        assert!(args.iter().any(|arg| arg == "-n"));
        assert!(!args.iter().any(|arg| arg == "-y"));
        let video = ffmpeg_args(input, "mov", OutputFormat::Mov, Path::new("out.mov"));
        assert!(video.windows(2).any(|pair| pair == ["-map", "0:V:0"]));
        assert!(video.windows(2).any(|pair| pair == ["-map", "0:a:0?"]));
    }

    #[test]
    fn publishing_never_replaces_original_existing_outputs_or_escapes_the_folder() {
        let directory = test_directory();
        let scratch = Scratch::new(&directory.0).unwrap();
        let original = directory.0.join("clip.mp4");
        let existing = directory.0.join("clip (2).mp4");
        fs::write(&original, b"original").unwrap();
        fs::write(&existing, b"existing").unwrap();
        let rendered = scratch.0.join("media.mp4");
        fs::write(&rendered, b"converted").unwrap();
        let outside = test_directory();
        assert!(publish_output(&outside.0, &rendered, "clip", OutputFormat::Mp4).is_err());
        assert!(publish_output(&directory.0, &rendered, "../clip", OutputFormat::Mp4).is_err());
        let result = publish_output(&directory.0, &rendered, "clip", OutputFormat::Mp4).unwrap();
        assert_eq!(result, directory.0.join("clip (3).mp4"));
        assert_eq!(fs::read(&original).unwrap(), b"original");
        assert_eq!(fs::read(&existing).unwrap(), b"existing");
        assert_eq!(fs::read(result).unwrap(), b"converted");
    }

    #[test]
    fn only_the_current_job_can_be_cancelled() {
        let converter = Converter::default();
        let job = Uuid::new_v4();
        let permit = converter.start(job).unwrap();
        assert!(converter.start(Uuid::new_v4()).is_err());
        assert!(!converter.cancel(Uuid::new_v4()).unwrap());
        assert!(converter.cancel(job).unwrap());
        assert!(permit.cancelled.load(Ordering::Relaxed));
        drop(permit);
        assert!(converter.start(Uuid::new_v4()).is_ok());
    }

    #[test]
    fn ffmpeg_converts_real_media_offline_and_keeps_the_input() {
        let binary = crate::screen::test_ffmpeg();
        assert!(binary.is_file(), "FFmpeg must be installed with npm ci");
        let directory = test_directory();
        let source = directory.0.join("entrada & micrófono.mp4");
        assert!(crate::screen::command(&binary).args([
            "-v", "error", "-n", "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=24:duration=1",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=1", "-c:v", "libx264", "-c:a", "aac", "-shortest",
        ]).arg(&source).status().unwrap().success());
        let original = fs::read(&source).unwrap();
        let (input, demuxer, stem) = input_file(&source).unwrap();
        for format in [OutputFormat::Mp3, OutputFormat::Mov] {
            let scratch = Scratch::new(&directory.0).unwrap();
            let temp = scratch.0.join(format!("media.{}", format.extension()));
            let mut last = None;
            let args = ffmpeg_args(&input, demuxer, format, &temp);
            assert!(run_conversion(&binary, &args, format, &AtomicBool::new(false), |percent| {
                assert!(percent < 100 && Some(percent) > last);
                last = Some(percent);
            }).unwrap());
            let output = publish_output(&directory.0, &temp, &stem, format).unwrap();
            assert!(output.is_file());
        }
        let scratch = Scratch::new(&directory.0).unwrap();
        let temp = scratch.0.join("cancelled.mp3");
        let mut args = ffmpeg_args(&input, demuxer, OutputFormat::Mp3, &temp);
        let input_option = args.iter().position(|arg| arg == "-i").unwrap();
        args.insert(input_option, "-re".into());
        let cancelled = AtomicBool::new(false);
        let finished = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(250));
                cancelled.store(true, Ordering::Relaxed);
            });
            run_conversion(&binary, &args, OutputFormat::Mp3, &cancelled, |_| {}).unwrap()
        });
        assert!(!finished);
        assert!(cancelled.load(Ordering::Relaxed));
        drop(scratch);
        assert!(!temp.exists());
        assert_eq!(fs::read(&source).unwrap(), original);
        assert_eq!(timestamp("00:12:18.250"), Some(738.25));
        assert_eq!(timestamp("N/A"), None);
    }
}
