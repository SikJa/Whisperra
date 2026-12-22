use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingState {
    pub phase: String,
    pub seconds: f64,
    pub level: f32,
    pub session: String,
    pub error: String,
    pub text: String,
    pub muted: bool,
    pub progress: String,
}
#[derive(Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub sample_rate: u32,
    pub created_at: String,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recovery {
    pub id: String,
    pub created_at: String,
    pub seconds: f64,
    pub path: String,
}
type Reply = mpsc::Sender<Result<String, String>>;
enum Command {
    Start(String, Reply),
    Pause(Reply),
    Stop(Reply),
}
#[derive(Clone)]
pub struct Recorder {
    tx: mpsc::Sender<Command>,
    pub state: Arc<Mutex<RecordingState>>,
    pub(crate) signal: Arc<(Mutex<u64>, Condvar)>,
    pub root: PathBuf,
}
struct Capture {
    stream: Option<cpal::Stream>,
    rx: mpsc::Receiver<Vec<i16>>,
    input: Arc<InputBuffer>,
    faults: mpsc::Receiver<String>,
    sync: DiskSync,
    file: File,
    dir: PathBuf,
    rate: u32,
    samples: u64,
    synced: Instant,
    paused: Arc<AtomicBool>,
    scratch: Vec<u8>,
}

pub(crate) fn notify_signal(signal: &(Mutex<u64>, Condvar)) {
    let (lock, cvar) = signal;
    let mut seq = lock.lock().unwrap_or_else(|e| e.into_inner());
    *seq = seq.wrapping_add(1);
    cvar.notify_all();
}

// Bound by audio duration, not by the device's variable callback block size.
struct InputBuffer {
    tx: mpsc::Sender<Vec<i16>>,
    queued: AtomicUsize,
    limit: usize,
    failed: AtomicBool,
    faults: mpsc::SyncSender<String>,
}
impl InputBuffer {
    fn fail(&self, message: String) {
        if !self.failed.swap(true, Ordering::Relaxed) {
            let _ = self.faults.try_send(message);
        }
    }
    fn send(&self, samples: Vec<i16>) {
        if samples.is_empty() || self.failed.load(Ordering::Relaxed) {
            return;
        }
        let count = samples.len();
        if self
            .queued
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                n.checked_add(count).filter(|total| *total <= self.limit)
            })
            .is_err()
        {
            self.fail("El guardado se atraso mas de 30 segundos. Se detuvo la grabacion para no ocultar perdida de audio.".into());
            return;
        }
        if self.tx.send(samples).is_err() {
            self.queued.fetch_sub(count, Ordering::Relaxed);
            self.fail("Se cerro el canal interno de audio.".into());
        }
    }
}

// Slow disk flushes must not block the audio consumer. Only one flush is queued.
struct DiskSync {
    tx: Option<mpsc::SyncSender<()>>,
    worker: Option<std::thread::JoinHandle<Result<(), String>>>,
    errors: mpsc::Receiver<String>,
}
impl DiskSync {
    fn new(file: File) -> Result<Self, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        let (errors_tx, errors) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("whispera-audio-sync".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    if let Err(e) = file.sync_data() {
                        let message = format!("No se pudo sincronizar el audio con el disco: {e}");
                        let _ = errors_tx.send(message.clone());
                        return Err(message);
                    }
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            tx: Some(tx),
            worker: Some(worker),
            errors,
        })
    }
    fn finish(&mut self) -> Result<(), String> {
        self.tx.take();
        match self.worker.take() {
            Some(worker) => worker
                .join()
                .map_err(|_| "El hilo de sincronizacion de audio fallo".to_string())?,
            None => Ok(()),
        }
    }
}
impl Drop for DiskSync {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

impl Recorder {
    pub fn new(root: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(Mutex::new(RecordingState {
            phase: "idle".into(),
            ..Default::default()
        }));
        let signal = Arc::new((Mutex::new(0u64), Condvar::new()));
        let view = state.clone();
        let wake = signal.clone();
        let dir = root.clone();
        std::thread::Builder::new()
            .name("whispera-audio".into())
            .spawn(move || worker(rx, view, wake, dir))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            tx,
            state,
            signal,
            root,
        })
    }
    fn request(&self, make: impl FnOnce(Reply) -> Command) -> Result<String, String> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(make(tx))
            .map_err(|_| "El motor de audio se cerro")?;
        rx.recv().map_err(|_| "El motor de audio no respondio")?
    }
    pub fn start(&self, device: &str) -> Result<String, String> {
        let device = device.to_owned();
        self.request(|reply| Command::Start(device, reply))
    }
    pub fn pause(&self) -> Result<String, String> {
        self.request(Command::Pause)
    }
    pub fn stop(&self) -> Result<String, String> {
        self.request(Command::Stop)
    }
    pub fn snapshot(&self) -> RecordingState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn change(&self, f: impl FnOnce(&mut RecordingState)) {
        {
            f(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()));
        }
        notify_signal(&self.signal);
    }
    pub(crate) fn notify(&self) {
        notify_signal(&self.signal);
    }
}

// Defeats a cpal 0.16.0 Windows bug where cpal passes GetCurrentThreadId()
// instead of GetCurrentThread() to SetThreadPriority, leaving the WASAPI
// capture callback thread at normal priority and vulnerable to CPU stalls.
#[cfg(target_os = "windows")]
#[inline]
pub(crate) fn boost_cpal_callback_thread(boosted: &AtomicBool) {
    if !boosted.load(Ordering::Relaxed) && !boosted.swap(true, Ordering::Relaxed) {
        unsafe {
            use windows::Win32::System::Threading::{
                GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
            };
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        }
    }
}
#[cfg(not(target_os = "windows"))]
#[inline]
fn boost_cpal_callback_thread(_boosted: &AtomicBool) {}
fn send_samples<T: Copy>(
    data: &[T],
    channels: usize,
    convert: impl Fn(T) -> f32,
    input: &InputBuffer,
    paused: &AtomicBool,
) {
    if paused.load(Ordering::Relaxed) {
        return;
    }
    let mono = data
        .chunks_exact(channels)
        .map(|frame| {
            let x = frame.iter().map(|v| convert(*v)).sum::<f32>() / channels as f32;
            (x.clamp(-1., 1.) * 32767.).round() as i16
        })
        .collect();
    input.send(mono);
}
/// Names of the microphones Windows/macOS currently expose, for Configuración.
pub fn input_devices() -> Vec<String> {
    cpal::default_host()
        .input_devices()
        .map(|devices| devices.filter_map(|device| device.name().ok()).collect())
        .unwrap_or_default()
}
// An empty or unplugged choice falls back to the system default microphone.
// Avoids scanning every COM device property store on hotkey start when the
// default mic matches or a previously resolved device is already cached.
fn resolve_input_device(
    preferred: &str,
    cached: &mut Option<(String, cpal::Device)>,
) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if preferred.is_empty() {
        *cached = None;
        return host.default_input_device();
    }
    let default = host.default_input_device();
    if default
        .as_ref()
        .is_some_and(|d| d.name().ok().as_deref() == Some(preferred))
    {
        if let Some(dev) = default {
            *cached = Some((preferred.to_owned(), dev.clone()));
            return Some(dev);
        }
        return None;
    }
    if let Some(found) = host
        .input_devices()
        .ok()
        .and_then(|mut devices| devices.find(|d| d.name().is_ok_and(|name| name == preferred)))
    {
        *cached = Some((preferred.to_owned(), found.clone()));
        return Some(found);
    }
    *cached = None;
    default
}
// A microphone that fails to open leaves no audio to recover; do not leave an
// empty session folder behind, since retention only removes finished sessions.
fn begin(
    root: &Path,
    preferred: &str,
    cached: &mut Option<(String, cpal::Device)>,
) -> Result<Capture, String> {
    crate::permissions::ensure_microphone()?;
    if !preferred.is_empty() {
        if let Some(device) = cached
            .as_ref()
            .filter(|(name, _)| name == preferred)
            .map(|(_, dev)| dev.clone())
        {
            let mut created = None;
            match open_capture_with_device(root, &device, &mut created) {
                Ok(capture) => return Ok(capture),
                Err(_) => {
                    if let Some(dir) = created {
                        let _ = fs::remove_dir_all(dir);
                    }
                    *cached = None;
                }
            }
        }
    }
    let device = resolve_input_device(preferred, cached).ok_or("No hay microfono disponible")?;
    let mut created = None;
    let result = open_capture_with_device(root, &device, &mut created);
    if let (Err(_), Some(dir)) = (&result, created) {
        let _ = fs::remove_dir_all(dir);
    }
    if result.is_err() {
        *cached = None;
    }
    result
}
fn open_capture_with_device(
    root: &Path,
    device: &cpal::Device,
    created: &mut Option<PathBuf>,
) -> Result<Capture, String> {
    let config = device
        .default_input_config()
        .map_err(|e| format!("No se pudo abrir el microfono: {e}"))?;
    let rate = config.sample_rate().0;
    let channels = config.channels() as usize;
    let (tx, rx) = mpsc::channel();
    let (fault_tx, faults) = mpsc::sync_channel(1);
    let input = Arc::new(InputBuffer {
        tx,
        queued: AtomicUsize::new(0),
        limit: rate as usize * 30,
        failed: AtomicBool::new(false),
        faults: fault_tx,
    });
    let paused = Arc::new(AtomicBool::new(false));
    let p = paused.clone();
    let f = input.clone();
    let err = input.clone();
    let error = move |e: cpal::StreamError| {
        err.fail(format!("El microfono interrumpio la captura: {e}"));
    };
    let cfg = crate::video_audio_clock::capture_config(&config);
    let boosted = AtomicBool::new(false);
    // Open and start the microphone stream before touching disk so the user's
    // first syllable buffers in memory while session.json is created.
    let stream =
        match config.sample_format() {
            cpal::SampleFormat::F32 => device.build_input_stream(
                &cfg,
                move |data: &[f32], _| {
                    boost_cpal_callback_thread(&boosted);
                    send_samples(data, channels, |x| x, &f, &p);
                },
                error,
                None,
            ),
            cpal::SampleFormat::I16 => device.build_input_stream(
                &cfg,
                move |data: &[i16], _| {
                    boost_cpal_callback_thread(&boosted);
                    send_samples(data, channels, |x| x as f32 / 32768., &f, &p);
                },
                error,
                None,
            ),
            cpal::SampleFormat::U16 => device.build_input_stream(
                &cfg,
                move |data: &[u16], _| {
                    boost_cpal_callback_thread(&boosted);
                    send_samples(data, channels, |x| (x as f32 - 32768.) / 32768., &f, &p);
                },
                error,
                None,
            ),
            // Some USB and studio interfaces only expose 32-bit or 64-bit formats.
            cpal::SampleFormat::I32 => device.build_input_stream(
                &cfg,
                move |data: &[i32], _| {
                    boost_cpal_callback_thread(&boosted);
                    send_samples(data, channels, |x| x as f32 / 2_147_483_648., &f, &p);
                },
                error,
                None,
            ),
            cpal::SampleFormat::F64 => device.build_input_stream(
                &cfg,
                move |data: &[f64], _| {
                    boost_cpal_callback_thread(&boosted);
                    send_samples(data, channels, |x| x as f32, &f, &p);
                },
                error,
                None,
            ),
            _ => return Err(
                "Formato del microfono no compatible. Selecciona PCM 16/32 bits o float en el sistema."
                    .into(),
            ),
        }
        .map_err(|e| format!("Error de microfono: {e}"))?;
    stream.play().map_err(|e| e.to_string())?;
    let id = uuid::Uuid::new_v4().to_string();
    let dir = root.join(&id);
    fs::create_dir(&dir).map_err(|e| e.to_string())?;
    *created = Some(dir.clone());
    let manifest = Manifest {
        id,
        sample_rate: rate,
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    // Flush without blocking start on a synchronous disk/AV sync_all() barrier.
    write_new_fast(
        &dir.join("session.json"),
        &serde_json::to_vec(&manifest).map_err(|e| e.to_string())?,
    )?;
    let file = File::create(dir.join("audio.pcm")).map_err(|e| e.to_string())?;
    let sync = DiskSync::new(file.try_clone().map_err(|e| e.to_string())?)?;
    Ok(Capture {
        stream: Some(stream),
        rx,
        input,
        faults,
        sync,
        file,
        dir,
        rate,
        samples: 0,
        synced: Instant::now(),
        paused,
        scratch: Vec::with_capacity(4096),
    })
}
impl Capture {
    fn drain(&mut self, view: &Arc<Mutex<RecordingState>>) -> Result<(), String> {
        self.drain_blocks(view, 128)
    }
    fn drain_blocks(
        &mut self,
        view: &Arc<Mutex<RecordingState>>,
        blocks: usize,
    ) -> Result<(), String> {
        let mut level = 0f32;
        for _ in 0..blocks {
            let Ok(data) = self.rx.try_recv() else {
                break;
            };
            self.input.queued.fetch_sub(data.len(), Ordering::Relaxed);
            self.scratch.clear();
            let needed = data.len() * 2;
            if self.scratch.capacity() < needed {
                self.scratch.reserve(needed);
            }
            for &s in &data {
                self.scratch.extend_from_slice(&s.to_le_bytes());
            }
            self.file
                .write_all(&self.scratch)
                .map_err(|e| format!("No se pudo guardar el audio: {e}"))?;
            self.samples += data.len() as u64;
            level = level.max(
                data.iter()
                    .map(|v| (*v as f32).abs() / 32768.)
                    .fold(0f32, f32::max),
            );
        }
        if self.synced.elapsed() >= Duration::from_secs(1) {
            if let Some(tx) = &self.sync.tx {
                let _ = tx.try_send(());
            }
            self.synced = Instant::now();
        }
        let mut state = view.lock().unwrap_or_else(|e| e.into_inner());
        state.seconds = self.samples as f64 / self.rate as f64;
        state.level = level;
        Ok(())
    }
    fn finish(mut self, view: &Arc<Mutex<RecordingState>>) -> Result<String, String> {
        drop(self.stream.take());
        let result = (|| {
            self.drain_blocks(view, usize::MAX)?;
            self.sync.finish()?;
            // Flush to OS page cache without blocking stop on a synchronous sync_all()
            // barrier; async background persistence performs durable sync_all().
            self.file
                .flush()
                .map_err(|e| format!("No se pudo finalizar el audio en disco: {e}"))?;
            if let Ok(error) = self.faults.try_recv() {
                return Err(error);
            }
            if self.samples == 0 {
                return Err(
                    "El microfono no entrego audio. Revisa los permisos del sistema.".into(),
                );
            }
            Ok(self.dir.file_name().unwrap().to_string_lossy().into_owned())
        })();
        if let Err(error) = &result {
            record_capture_error(&self.dir, error);
        }
        result
    }
}
fn record_capture_error(dir: &Path, error: &str) {
    let diagnostic = serde_json::json!({ "at": chrono::Utc::now().to_rfc3339(), "error": error });
    if let Ok(bytes) = serde_json::to_vec(&diagnostic) {
        let _ = write_new(&dir.join("capture-error.json"), &bytes);
    }
}
fn receive_command(rx: &mpsc::Receiver<Command>, capturing: bool) -> Result<Command, mpsc::RecvTimeoutError> {
    if capturing {
        rx.recv_timeout(Duration::from_millis(10))
    } else {
        rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
    }
}

fn worker(
    rx: mpsc::Receiver<Command>,
    view: Arc<Mutex<RecordingState>>,
    signal: Arc<(Mutex<u64>, Condvar)>,
    root: PathBuf,
) {
    crate::boost_current_thread();
    let mut capture: Option<Capture> = None;
    let mut cached_device: Option<(String, cpal::Device)> = None;
    loop {
        if let Some(c) = capture.as_mut() {
            let result = c.drain(&view).and_then(|_| {
                if let Ok(error) = c.faults.try_recv() {
                    return Err(error);
                }
                if let Ok(error) = c.sync.errors.try_recv() {
                    return Err(error);
                }
                Ok(())
            });
            if let Err(mut error) = result {
                if let Some(c) = capture.take() {
                    let dir = c.dir.clone();
                    if let Err(finish_error) = c.finish(&view) {
                        error = format!("{error} Error al finalizar: {finish_error}");
                    }
                    record_capture_error(&dir, &error);
                }
                {
                    let mut s = view.lock().unwrap_or_else(|e| e.into_inner());
                    s.phase = "error".into();
                    s.error = format!("{error} El audio guardado esta en Recuperar.");
                }
                notify_signal(&signal);
            }
        }
        match receive_command(&rx, capture.is_some()) {
            Ok(Command::Start(device, reply)) => {
                if capture.is_some() {
                    let _ = reply.send(Err("Ya estas grabando".into()));
                    continue;
                }
                match begin(&root, &device, &mut cached_device) {
                    Ok(c) => {
                        let id = c.dir.file_name().unwrap().to_string_lossy().into_owned();
                        *view.lock().unwrap_or_else(|e| e.into_inner()) = RecordingState {
                            phase: "recording".into(),
                            session: id.clone(),
                            ..Default::default()
                        };
                        notify_signal(&signal);
                        capture = Some(c);
                        let _ = reply.send(Ok(id));
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e));
                    }
                }
            }
            Ok(Command::Pause(reply)) => {
                if let Some(c) = capture.as_ref() {
                    let paused = !c.paused.load(Ordering::Relaxed);
                    c.paused.store(paused, Ordering::Relaxed);
                    view.lock().unwrap_or_else(|e| e.into_inner()).phase =
                        if paused { "paused" } else { "recording" }.into();
                    notify_signal(&signal);
                    let _ = reply.send(Ok(String::new()));
                } else {
                    let _ = reply.send(Err("No hay grabacion activa".into()));
                }
            }
            Ok(Command::Stop(reply)) => {
                let result = if let Some(c) = capture.take() {
                    c.finish(&view)
                } else {
                    Err("No hay grabacion activa".into())
                };
                {
                    let mut s = view.lock().unwrap_or_else(|e| e.into_inner());
                    match &result {
                        Ok(_) => s.phase = "ready".into(),
                        Err(e) => {
                            s.phase = "error".into();
                            s.error = e.clone();
                        }
                    }
                }
                notify_signal(&signal);
                let _ = reply.send(result);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(c) = capture.take() {
                    let _ = c.finish(&view);
                }
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}
pub(crate) fn write_new_fast(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut f = File::options()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    f.write_all(bytes)
        .and_then(|_| f.flush())
        .map_err(|e| e.to_string())
}
pub fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut f = File::options()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    f.write_all(bytes)
        .and_then(|_| f.sync_all())
        .map_err(|e| e.to_string())
}
pub fn session_dir(root: &Path, id: &str) -> Result<PathBuf, String> {
    uuid::Uuid::parse_str(id).map_err(|_| "Identificador de audio invalido")?;
    let path = root.join(id);
    if !path.is_dir() {
        return Err("El audio no existe".into());
    }
    Ok(path)
}
pub fn recoveries(root: &Path) -> Result<Vec<Recovery>, String> {
    let mut result = vec![];
    for entry in fs::read_dir(root).map_err(|e| e.to_string())?.flatten() {
        let dir = entry.path();
        if dir.join("completed.json").exists() || dir.join("cancelled.json").exists() {
            continue;
        }
        let Ok(bytes) = fs::read(dir.join("session.json")) else {
            continue;
        };
        let Ok(m) = serde_json::from_slice::<Manifest>(&bytes) else {
            continue;
        };
        let len = fs::metadata(dir.join("audio.pcm"))
            .map(|m| m.len())
            .unwrap_or(0);
        if len > 0 && m.sample_rate > 0 {
            result.push(Recovery {
                id: m.id,
                created_at: m.created_at,
                seconds: len as f64 / 2. / m.sample_rate as f64,
                path: dir.to_string_lossy().into_owned(),
            });
        }
    }
    result.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(result)
}
pub(crate) fn encode_pcm16_mono_wav(rate: u32, pcm_le: &[u8]) -> Vec<u8> {
    let data_len = pcm_le.len() as u32;
    let mut wav = Vec::with_capacity(44 + pcm_le.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36u32.saturating_add(data_len)).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate.saturating_mul(2)).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(pcm_le);
    wav
}
fn trim_pcm16_mono(samples: &[i16], rate: u32) -> Option<Vec<u8>> {
    let chunk = (rate as usize / 2).max(1);
    let audible: Vec<bool> = samples
        .chunks(chunk)
        .map(|s| {
            // Variance, not raw power: a microphone DC offset is not sound.
            let n = s.len() as f64;
            let mean = s.iter().map(|x| *x as f64 / 32768.).sum::<f64>() / n;
            s.iter().map(|x| (*x as f64 / 32768. - mean).powi(2)).sum::<f64>() / n
                > 0.0015f64.powi(2)
        })
        .collect();
    if !audible.iter().any(|x| *x) {
        return None;
    }
    let mut kept = Vec::with_capacity(samples.len() * 2);
    for (i, block) in samples.chunks(chunk).enumerate() {
        // Keep neighbouring half-seconds so quiet consonants and word tails survive.
        if audible[i] || i > 0 && audible[i - 1] || i + 1 < audible.len() && audible[i + 1] {
            for s in block {
                kept.extend_from_slice(&s.to_le_bytes());
            }
        }
    }
    Some(encode_pcm16_mono_wav(rate, &kept))
}
// Builds trimmed (or full) WAV parts in memory directly from `audio.pcm` so the
// hot dictation path never writes or re-reads temporary WAV files on disk.
pub fn materialize_memory(
    dir: &Path,
    part_bytes: usize,
    trim: bool,
) -> Result<Vec<Option<Vec<u8>>>, String> {
    let m: Manifest =
        serde_json::from_slice(&fs::read(dir.join("session.json")).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    if m.sample_rate == 0 || part_bytes < 2 {
        return Err("Formato de recuperacion invalido".into());
    }
    let mut input = File::open(dir.join("audio.pcm")).map_err(|e| e.to_string())?;
    let mut parts = vec![];
    loop {
        let mut bytes = vec![];
        Read::by_ref(&mut input)
            .take((part_bytes / 2 * 2) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() < 2 {
            break;
        }
        let even = bytes.len() / 2 * 2;
        if trim {
            let samples: Vec<i16> = bytes[..even]
                .chunks_exact(2)
                .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            parts.push(trim_pcm16_mono(&samples, m.sample_rate));
        } else {
            parts.push(Some(encode_pcm16_mono_wav(m.sample_rate, &bytes[..even])));
        }
    }
    if parts.is_empty() {
        return Err("El archivo de audio esta vacio".into());
    }
    Ok(parts)
}
// Work only on a derived WAV. Never rewrite the durable microphone PCM.
// Ok(None) means nothing audible: uploading it only makes Whisper invent words.
#[cfg(test)]
pub fn trimmed_copy(path: &Path) -> Result<Option<PathBuf>, String> {
    let mut reader = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    if spec.channels != 1
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
    {
        return Ok(Some(path.to_path_buf()));
    }
    let samples: Vec<i16> = reader
        .samples::<i16>()
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let Some(wav) = trim_pcm16_mono(&samples, spec.sample_rate) else {
        return Ok(None);
    };
    let output = path.with_extension("trim.wav");
    fs::write(&output, &wav).map_err(|e| e.to_string())?;
    Ok(Some(output))
}
// Raw PCM + immutable format metadata remain the recovery source, even if a WAV is interrupted.
pub fn materialize(dir: &Path, part_bytes: usize) -> Result<Vec<PathBuf>, String> {
    let m: Manifest =
        serde_json::from_slice(&fs::read(dir.join("session.json")).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    if m.sample_rate == 0 || part_bytes < 2 {
        return Err("Formato de recuperacion invalido".into());
    }
    let mut input = File::open(dir.join("audio.pcm")).map_err(|e| e.to_string())?;
    let mut parts = vec![];
    loop {
        let mut bytes = vec![];
        Read::by_ref(&mut input)
            .take((part_bytes / 2 * 2) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() < 2 {
            break;
        }
        let even = bytes.len() / 2 * 2;
        let output = dir.join(format!("part-{:04}.wav", parts.len()));
        fs::write(&output, encode_pcm16_mono_wav(m.sample_rate, &bytes[..even]))
            .map_err(|e| e.to_string())?;
        parts.push(output);
    }
    if parts.is_empty() {
        return Err("El archivo de audio esta vacio".into());
    }
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn performance_idle_receive_waits_for_command_without_polling() {
        let (tx, rx) = mpsc::channel();
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            let (reply, _) = mpsc::channel();
            tx.send(Command::Stop(reply)).unwrap();
        });
        let mut wakeups = 0;
        loop {
            match receive_command(&rx, false) {
                Ok(Command::Stop(_)) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => wakeups += 1,
                _ => panic!("Unexpected idle command result"),
            }
        }
        sender.join().unwrap();
        assert_eq!(wakeups, 0, "Idle audio worker should wake only for commands");
        let (tx, rx) = mpsc::channel();
        assert!(matches!(receive_command(&rx, true), Err(mpsc::RecvTimeoutError::Timeout)));
        drop(tx);
        assert!(matches!(receive_command(&rx, false), Err(mpsc::RecvTimeoutError::Disconnected)));
    }
    #[test]
    fn trim_preserves_source_and_guard_audio() {
        let dir = std::env::temp_dir().join(format!("whispera-trim-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("source.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        for i in 0..160000 {
            w.write_sample(if (72000..80000).contains(&i) {
                (4000. * (i as f64 * 0.3).sin()) as i16
            } else {
                0
            })
            .unwrap();
        }
        w.finalize().unwrap();
        let before = fs::read(&path).unwrap();
        let out = trimmed_copy(&path).unwrap().unwrap();
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_ne!(out, path);
        let trimmed = hound::WavReader::open(out).unwrap();
        assert_eq!(trimmed.duration(), 24000);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn long_audio_roundtrip_and_crash_recovery() {
        let root =
            std::env::temp_dir().join(format!("whispera-audio-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        write_new(
            &root.join("session.json"),
            br#"{"id":"test","sample_rate":16000,"created_at":"2026-01-01"}"#,
        )
        .unwrap();
        let samples = 16000 * 60 * 30;
        let mut raw = File::create(root.join("audio.pcm")).unwrap();
        let block = vec![42u8; 32000];
        for _ in 0..1800 {
            raw.write_all(&block).unwrap();
        }
        raw.sync_all().unwrap();
        drop(raw);
        let parts = materialize(&root, 16_000_000).unwrap();
        assert!(parts.len() > 1);
        let total: u32 = parts
            .iter()
            .map(|p| hound::WavReader::open(p).unwrap().duration())
            .sum();
        assert_eq!(total, samples);
        for p in &parts {
            assert!(p.metadata().unwrap().len() < 24_000_000);
        }
        assert_eq!(materialize(&root, 16_000_000).unwrap().len(), parts.len());
        for p in parts {
            fs::remove_file(p).unwrap();
        }
        fs::remove_file(root.join("session.json")).unwrap();
        fs::remove_file(root.join("audio.pcm")).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn rejects_traversal() {
        assert!(session_dir(Path::new("."), "../x").is_err());
    }
    #[test]
    fn stereo_downmix() {
        let (input, rx, _) = test_input(16000);
        send_samples(
            &[1f32, -1., 0.5, 0.5],
            2,
            |x| x,
            &input,
            &AtomicBool::new(false),
        );
        assert_eq!(rx.recv().unwrap(), vec![0, 16384]);
    }
    fn test_input(
        limit: usize,
    ) -> (
        Arc<InputBuffer>,
        mpsc::Receiver<Vec<i16>>,
        mpsc::Receiver<String>,
    ) {
        let (tx, rx) = mpsc::channel();
        let (faults, errors) = mpsc::sync_channel(1);
        (
            Arc::new(InputBuffer {
                tx,
                queued: AtomicUsize::new(0),
                limit,
                failed: AtomicBool::new(false),
                faults,
            }),
            rx,
            errors,
        )
    }
    #[test]
    fn buffering_handles_more_than_128_device_callbacks_without_loss() {
        let (input, rx, errors) = test_input(48000 * 30);
        for _ in 0..300 {
            input.send(vec![123; 480]);
        }
        assert!(errors.try_recv().is_err());
        assert_eq!(input.queued.load(Ordering::Relaxed), 144000);
        assert_eq!(rx.try_iter().map(|b| b.len()).sum::<usize>(), 144000);
    }
    #[test]
    fn buffer_limit_reports_loss_and_preserves_only_contiguous_prefix() {
        let (input, rx, errors) = test_input(4);
        input.send(vec![1, 2, 3, 4]);
        input.send(vec![5]);
        input.queued.store(0, Ordering::Relaxed);
        input.send(vec![6]);
        assert!(errors.recv().unwrap().contains("30 segundos"));
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![vec![1, 2, 3, 4]]);
    }
    #[test]
    fn microphone_and_disconnected_consumer_have_distinct_errors() {
        let (input, rx, errors) = test_input(4);
        drop(rx);
        input.send(vec![1]);
        assert!(errors.recv().unwrap().contains("canal interno"));
        assert_eq!(input.queued.load(Ordering::Relaxed), 0);
        let (input, _, errors) = test_input(4);
        input.fail("El microfono interrumpio la captura: device disconnected".into());
        assert!(errors.recv().unwrap().contains("device disconnected"));
    }
    #[test]
    fn finish_drains_entire_backlog_and_keeps_recovery_pcm() {
        let dir = std::env::temp_dir().join(format!("whispera-drain-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let file = File::create(dir.join("audio.pcm")).unwrap();
        let sync = DiskSync::new(file.try_clone().unwrap()).unwrap();
        let (input, rx, faults) = test_input(48000 * 30);
        for _ in 0..300 {
            input.send(vec![123; 480]);
        }
        let capture = Capture {
            stream: None,
            rx,
            input,
            faults,
            sync,
            file,
            dir: dir.clone(),
            rate: 48000,
            samples: 0,
            synced: Instant::now(),
            paused: Arc::new(AtomicBool::new(false)),
            scratch: Vec::new(),
        };
        let view = Arc::new(Mutex::new(RecordingState::default()));
        capture.finish(&view).unwrap();
        assert_eq!(view.lock().unwrap().seconds, 3.0);
        let bytes = fs::read(dir.join("audio.pcm")).unwrap();
        assert_eq!(bytes.len(), 288000);
        assert!(bytes
            .chunks_exact(2)
            .all(|b| i16::from_le_bytes([b[0], b[1]]) == 123));
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn stalled_flush_does_not_block_audio_drain() {
        let dir = std::env::temp_dir().join(format!("whispera-sync-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let file = File::create(dir.join("audio.pcm")).unwrap();
        let (flush_tx, _flush_rx) = mpsc::sync_channel(1);
        flush_tx.send(()).unwrap();
        let (_error_tx, errors) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            release_rx.recv().unwrap();
            Ok(())
        });
        let sync = DiskSync {
            tx: Some(flush_tx),
            worker: Some(worker),
            errors,
        };
        let (input, rx, faults) = test_input(48000 * 30);
        input.send(vec![123; 480]);
        let capture_dir = dir.clone();
        let (done_tx, done_rx) = mpsc::channel();
        let drain = std::thread::spawn(move || {
            // CPAL streams are thread-affine on macOS, even when this fixture has none.
            let mut capture = Capture {
                stream: None, rx, input, faults, sync, file, dir: capture_dir,
                rate: 48000, samples: 0, synced: Instant::now() - Duration::from_secs(2),
                paused: Arc::new(AtomicBool::new(false)),
                scratch: Vec::new(),
            };
            let result = capture.drain(&Arc::new(Mutex::new(RecordingState::default())));
            done_tx.send(result.map(|_| capture.samples)).unwrap();
        });
        let result = done_rx.recv_timeout(Duration::from_secs(2));
        release_tx.send(()).unwrap();
        drain.join().unwrap();
        assert_eq!(result.unwrap().unwrap(), 480);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn stop_does_not_report_success_after_input_failure() {
        let dir =
            std::env::temp_dir().join(format!("whispera-fault-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let file = File::create(dir.join("audio.pcm")).unwrap();
        let sync = DiskSync::new(file.try_clone().unwrap()).unwrap();
        let (input, rx, faults) = test_input(48000 * 30);
        input.send(vec![123; 480]);
        input.fail("El microfono interrumpio la captura: test failure".into());
        let capture = Capture {
            stream: None,
            rx,
            input,
            faults,
            sync,
            file,
            dir: dir.clone(),
            rate: 48000,
            samples: 0,
            synced: Instant::now(),
            paused: Arc::new(AtomicBool::new(false)),
            scratch: Vec::new(),
        };
        assert!(capture
            .finish(&Arc::new(Mutex::new(RecordingState::default())))
            .unwrap_err()
            .contains("test failure"));
        assert_eq!(fs::metadata(dir.join("audio.pcm")).unwrap().len(), 960);
        let diagnostic: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("capture-error.json")).unwrap()).unwrap();
        assert!(diagnostic["error"]
            .as_str()
            .unwrap()
            .contains("test failure"));
        fs::remove_dir_all(dir).unwrap();
    }
}
