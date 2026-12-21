use crate::{
    audio::{self, Recorder, RecordingState},
    groq,
    storage::{Rule, Settings, Store},
    system_audio,
};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tauri::{Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;

struct QueuedTake {
    pressed: std::time::Instant,
    target: Option<crate::paste::Target>,
}

enum PasteTarget {
    Capturing(std::thread::JoinHandle<Option<crate::paste::Target>>),
    Captured(crate::paste::Target),
}

pub struct Engine {
    pub recorder: Recorder,
    pub gate: Arc<Mutex<()>>,
    pub processing: AtomicBool,
    // Accessed under gate, together with the recording phase and processing flag.
    queued_start: Mutex<Option<QueuedTake>>,
    pub mute_journal: PathBuf,
    paste_target_pending: Mutex<Option<PasteTarget>>,
    pub(crate) paste_focus_gate: Mutex<()>,
    pub live: Mutex<std::collections::HashMap<String, crate::incremental::Live>>,
    local_stream: Mutex<Option<(String, crate::local_asr::LiveLocalStream)>>,
    claude_stream: Mutex<Option<(String, crate::cli_stt::ClaudeLive)>>,
    closed: Arc<AtomicBool>,
}
impl Drop for Engine {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        self.recorder.notify();
    }
}
impl Engine {
    pub fn new(root: PathBuf) -> Result<Self, String> {
        std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let mute_journal = root.join("sound-restore.json");
        let recorder = Recorder::new(root.join("recordings"))?;
        if let Err(e) = system_audio::restore(&mute_journal) {
            recorder.change(|s| s.error = e);
        }
        let gate = Arc::new(Mutex::new(()));
        let closed = Arc::new(AtomicBool::new(false));
        let weak_gate = Arc::downgrade(&gate);
        let weak_view = Arc::downgrade(&recorder.state);
        let signal = recorder.signal.clone();
        let stop_flag = closed.clone();
        let journal = mute_journal.clone();
        std::thread::Builder::new()
            .name("whispera-sound-recovery".into())
            .spawn(move || {
                let mut seen_seq = *signal.0.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if stop_flag.load(Ordering::Acquire) {
                        break;
                    }
                    let (Some(gate), Some(view)) = (weak_gate.upgrade(), weak_view.upgrade()) else {
                        break;
                    };
                    let needs_restore = view
                        .lock()
                        .map(|s| s.phase == "error" && s.muted)
                        .unwrap_or(false);
                    let mut retry_delay = None;
                    if needs_restore {
                        let Ok(_guard) = gate.lock() else {
                            break;
                        };
                        let restored = {
                            let Ok(mut state) = view.lock() else {
                                break;
                            };
                            if state.phase == "error" && state.muted {
                                if system_audio::restore(&journal).is_ok() {
                                    state.muted = false;
                                    Some(true)
                                } else {
                                    Some(false)
                                }
                            } else {
                                None
                            }
                        };
                        match restored {
                            Some(true) => audio::notify_signal(&signal),
                            Some(false) => retry_delay = Some(std::time::Duration::from_secs(2)),
                            None => {}
                        }
                    }
                    drop(gate);
                    drop(view);
                    let (lock, cvar) = &*signal;
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    if stop_flag.load(Ordering::Acquire) {
                        break;
                    }
                    if *guard == seen_seq {
                        guard = match retry_delay {
                            Some(wait) => {
                                cvar.wait_timeout(guard, wait)
                                    .unwrap_or_else(|e| e.into_inner())
                                    .0
                            }
                            None => cvar.wait(guard).unwrap_or_else(|e| e.into_inner()),
                        };
                    }
                    seen_seq = *guard;
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            recorder,
            gate,
            processing: AtomicBool::new(false),
            queued_start: Mutex::new(None),
            mute_journal,
            paste_target_pending: Mutex::new(None),
            paste_focus_gate: Mutex::new(()),
            live: Mutex::new(std::collections::HashMap::new()),
            local_stream: Mutex::new(None),
            claude_stream: Mutex::new(None),
            closed,
        })
    }
    fn queue_take(
        &self,
        pressed: std::time::Instant,
        capture: impl FnOnce() -> Option<crate::paste::Target>,
    ) -> Result<(), String> {
        let mut queued = self.queued_start.lock().map_err(|_| "Cola ocupada")?;
        queued.get_or_insert_with(|| QueuedTake { pressed, target: capture() });
        Ok(())
    }

    fn finish_processing(&self, session: &str, start: impl FnOnce(&RecordingState, QueuedTake)) {
        let _gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.recorder.snapshot();
        if state.session != session || !self.processing.load(Ordering::SeqCst) {
            return;
        }
        if state.phase == "processing" {
            // The worker exited unexpectedly. A later shortcut must still work.
            self.recorder.change(|state| {
                state.phase = "error".into();
                state.progress.clear();
                state.error = "La transcripcion se interrumpio. El audio sigue guardado.".into();
            });
            state = self.recorder.snapshot();
        }
        let queued = self.queued_start.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.processing.store(false, Ordering::SeqCst);
        if matches!(state.phase.as_str(), "done" | "error") {
            if let Some(queued) = queued {
                start(&state, queued);
            }
        }
    }

    pub fn restore(&self) {
        match system_audio::restore(&self.mute_journal) {
            Ok(()) => self.recorder.change(|s| s.muted = false),
            Err(e) => self.recorder.change(|s| s.error = e),
        }
    }
}
#[tauri::command]
pub async fn recording_state(engine: State<'_, Engine>) -> Result<RecordingState, String> {
    Ok(engine.recorder.snapshot())
}
#[tauri::command]
pub async fn pending_recordings(app: tauri::AppHandle) -> Result<Vec<audio::Recovery>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let engine = app.state::<Engine>();
        let current = engine.recorder.snapshot();
        Ok(audio::recoveries(&engine.recorder.root)?
            .into_iter()
            .filter(|r| {
                r.id != current.session
                    || !["recording", "paused", "processing"].contains(&current.phase.as_str())
            })
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn recording_action(action: String, app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || control(&app, &action))
        .await
        .map_err(|e| e.to_string())?
}
/// Decides start vs stop inside `engine.gate` so a second keypress while the
/// microphone is opening stops the take instead of failing with "Ya estas grabando".
/// Returns `Ok(true)` only when a new recording was started.
/// When the shortcut last stopped a take: a second press this soon is a double tap, not a new take.
static LAST_STOP: Mutex<Option<std::time::Instant>> = Mutex::new(None);
const DOUBLE_TAP: std::time::Duration = std::time::Duration::from_millis(400);

fn queue_start_while_processing(last_stop: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    last_stop.is_none_or(|at| now.duration_since(at) >= DOUBLE_TAP)
}

use crate::dictation_options::TakeMode;
/// How the current take was started (hold to talk, dictate and send, edit the selection).
/// Takes started from the recorder buttons or a queue have no entry and are plain toggles.
static TAKE_MODE: Mutex<Option<(String, TakeMode)>> = Mutex::new(None);

fn take_mode(session: &str) -> TakeMode {
    let mut slot = TAKE_MODE.lock().unwrap_or_else(|e| e.into_inner());
    match slot.take() {
        Some((id, mode)) if id == session => mode,
        other => {
            *slot = other;
            TakeMode::Toggle
        }
    }
}

pub fn toggle_dictation(app: &tauri::AppHandle) -> Result<bool, String> {
    toggle_dictation_as(app, TakeMode::Toggle)
}

/// Starts or stops dictation from one of its shortcuts. Only the plain toggle queues
/// a take while another is processing: a queued hold, send or edit would run later
/// without the key held, the destination it was meant for or its selection.
pub fn toggle_dictation_as(app: &tauri::AppHandle, mode: TakeMode) -> Result<bool, String> {
    let pressed = std::time::Instant::now();
    let _updating = crate::updates::work(app)?;
    let engine = app.state::<Engine>();
    let capture: fn() -> Option<crate::paste::Target> = if mode == TakeMode::Edit {
        crate::paste::capture_for_edit
    } else {
        crate::paste::capture
    };
    // Start capturing the foreground text field in parallel before acquiring `gate`
    // if we look idle; discarded if the locked phase turns out to be active.
    let maybe_start = !["recording", "paused", "processing"]
        .contains(&engine.recorder.snapshot().phase.as_str());
    let target_handle = maybe_start.then(|| std::thread::spawn(capture));
    let _guard = engine.gate.lock().map_err(|_| "El motor esta ocupado")?;
    let state = engine.recorder.snapshot();
    if state.phase == "processing" || engine.processing.load(Ordering::SeqCst) {
        let last_stop = *LAST_STOP.lock().unwrap_or_else(|e| e.into_inner());
        if mode == TakeMode::Toggle && queue_start_while_processing(last_stop, pressed) {
            // An in-progress restoration can expose a transient field.
            // Without a stable target, the next take stays copy-only.
            engine.queue_take(pressed, || {
                engine.paste_focus_gate.try_lock().ok().and_then(|_focus| crate::paste::capture())
            })?;
        }
        return Ok(false);
    }
    let action = if ["recording", "paused"].contains(&state.phase.as_str()) {
        "stop"
    } else {
        "start"
    };
    // An error on screen is closed by the shortcut; the next press starts a take.
    // Otherwise a failure that repeats on every start (a missing session) could never
    // be dismissed with the keyboard.
    if action == "start" && error_on_screen(app, &state) {
        dismiss_error(app, &engine);
        return Ok(false);
    }
    if action == "stop" {
        *LAST_STOP.lock().unwrap_or_else(|e| e.into_inner()) = Some(pressed);
        if mode == TakeMode::Send {
            // Finishing a take with the send shortcut is an explicit request to send it.
            let mut slot = TAKE_MODE.lock().unwrap_or_else(|e| e.into_inner());
            let keep_edit = slot.as_ref().is_some_and(|(id, mode)| id == &state.session && *mode == TakeMode::Edit);
            if !keep_edit {
                *slot = Some((state.session.clone(), TakeMode::Send));
            }
        }
    }
    let target_handle = target_handle
        .or_else(|| (action == "start").then(|| std::thread::spawn(capture)));
    control_locked(app, &engine, &state, action, pressed, target_handle.map(PasteTarget::Capturing))?;
    if action == "start" {
        *TAKE_MODE.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((engine.recorder.snapshot().session, mode));
    }
    Ok(action == "start")
}

/// Hold to talk: releasing the key stops the take it started, and only that one.
pub fn hold_released(app: &tauri::AppHandle) {
    let Ok(_updating) = crate::updates::work(app) else { return };
    let engine = app.state::<Engine>();
    let Ok(_guard) = engine.gate.lock() else { return };
    let state = engine.recorder.snapshot();
    let held = TAKE_MODE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|(id, mode)| id == &state.session && *mode == TakeMode::Hold);
    if !held
        || !["recording", "paused"].contains(&state.phase.as_str())
        || engine.processing.load(Ordering::SeqCst)
    {
        return;
    }
    let now = std::time::Instant::now();
    *LAST_STOP.lock().unwrap_or_else(|e| e.into_inner()) = Some(now);
    if let Err(error) = control_locked(app, &engine, &state, "stop", now, None) {
        engine.recorder.change(|s| s.error = error);
    }
}
pub fn control(app: &tauri::AppHandle, action: &str) -> Result<(), String> {
    let pressed = std::time::Instant::now();
    let _updating = crate::updates::work(app)?;
    // Capture in parallel while opening the microphone so UIA never delays recording start.
    let target_handle = (action == "start").then(|| std::thread::spawn(crate::paste::capture));
    let engine = app.state::<Engine>();
    let _guard = engine.gate.lock().map_err(|_| "El motor esta ocupado")?;
    let state = engine.recorder.snapshot();
    if engine.processing.load(Ordering::SeqCst) {
        return Err("La transcripcion sigue en curso".into());
    }
    control_locked(app, &engine, &state, action, pressed, target_handle.map(PasteTarget::Capturing))
}
fn control_locked(
    app: &tauri::AppHandle,
    engine: &Engine,
    state: &RecordingState,
    action: &str,
    pressed: std::time::Instant,
    target: Option<PasteTarget>,
) -> Result<(), String> {
    match action {
        "start" => {
            let settings: Settings = app.state::<Store>().get("settings")?;
            let rules: Vec<Rule> = app.state::<Store>().get("rules")?;
            let local = settings.transcription_engine == "local";
            if local {
                if !crate::local_asr::is_known_model(&settings.local_model) {
                    return Err("Modelo local desconocido".into());
                }
                if !crate::local_asr::is_installed(&settings.local_model) {
                    let name = crate::local_asr::model_name(&settings.local_model);
                    return Err(format!("Instalá el modelo local {name} en Configuración › Transcripción"));
                }
                crate::local_asr::preload(&settings);
            } else if !crate::stt_providers::active_profile_ready(&settings) {
                return Err(crate::stt_providers::active_profile_missing_key_error(&settings));
            } else {
                groq::warm_for(&settings);
            }
            if !["recording", "paused"].contains(&state.phase.as_str()) {
                system_audio::restore(&engine.mute_journal)?;
            }
            let id = engine.recorder.start(&settings.microphone)?;
            log_microphone_latency(app.clone(), engine.recorder.state.clone(), pressed);
            // Hands-free silence auto-stop watcher (when enabled in settings).
            if settings.auto_stop_secs > 0.0 {
                spawn_autostop_watcher(app.clone(), engine.recorder.clone(), id.clone(), f64::from(settings.auto_stop_secs));
            }
            // Local GPU streaming for models that advertise streaming (e.g. Nemotron 3.5 / Parakeet Unified EN).
            if local
                && settings.incremental_transcription
                && crate::local_asr::supports_live_stream(&settings.local_model)
            {
                let dir = engine.recorder.root.join(&id);
                let view = engine.recorder.clone();
                let watch = engine.recorder.clone();
                let session_id = id.clone();
                let watched_id = id.clone();
                let stream = crate::local_asr::LiveLocalStream::start(
                    dir,
                    settings.clone(),
                    rules.clone(),
                    move |partial| {
                        view.change(|s| {
                            if s.session == session_id && s.phase == "recording" {
                                s.text = partial;
                            }
                        });
                    },
                    move || {
                        let s = watch.snapshot();
                        s.session == watched_id && ["recording", "paused"].contains(&s.phase.as_str())
                    },
                );
                if let Ok(mut slot) = engine.local_stream.lock() {
                    if let Some((_, mut previous)) = slot.take() {
                        previous.abort();
                    }
                    *slot = Some((id.clone(), stream));
                }
            }
            // Claude's dictation socket accepts audio in real time: stream the take
            // while it is recorded so the pill shows its words live.
            let profile = crate::stt_providers::active_profile(&settings);
            if !local
                && settings.incremental_transcription
                && profile.kind == crate::stt_providers::SttProviderKind::Claude
            {
                let dir = engine.recorder.root.join(&id);
                let view = engine.recorder.clone();
                let watch = engine.recorder.clone();
                let session_id = id.clone();
                let watched_id = id.clone();
                let stream = crate::cli_stt::ClaudeLive::start(
                    dir,
                    settings.language.clone(),
                    rules.clone(),
                    std::time::Duration::from_secs(profile.timeout_secs),
                    move |partial| {
                        view.change(|s| {
                            if s.session == session_id && s.phase == "recording" {
                                s.text = partial;
                            }
                        });
                    },
                    move || {
                        let s = watch.snapshot();
                        s.session == watched_id && ["recording", "paused"].contains(&s.phase.as_str())
                    },
                );
                if let Ok(mut slot) = engine.claude_stream.lock() {
                    if let Some((_, mut previous)) = slot.take() {
                        previous.abort();
                    }
                    *slot = Some((id.clone(), stream));
                }
            }
            // A local model transcribes the whole take in well under a second, so
            // the windowed upload pipeline only matters for remote providers. Defer writing
            // incremental-plan.json off the synchronous hotkey-start path so disk
            // I/O never delays starting the mic or showing the recorder.
            if settings.incremental_transcription
                && !local
                && crate::stt_providers::supports_word_timestamps(&settings)
            {
                let dir = engine.recorder.root.join(&id);
                let stop = Arc::new(AtomicBool::new(false));
                let signal = stop.clone();
                let wake = Arc::new(tokio::sync::Notify::new());
                let wake_worker = wake.clone();
                let done = Arc::new(AtomicBool::new(false));
                let completed = done.clone();
                let view = engine.recorder.clone();
                let session = id.clone();
                let app_copy = app.clone();
                let inc_settings = settings.clone();
                let task = tauri::async_runtime::spawn(async move {
                    if !signal.load(Ordering::SeqCst) {
                        let prep_dir = dir.clone();
                        let prep = tauri::async_runtime::spawn_blocking(move || {
                            crate::incremental::prepare(&prep_dir, inc_settings, rules)
                        })
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r);
                        if let Err(e) = prep {
                            if !signal.load(Ordering::SeqCst) {
                                let _ = app_copy.state::<Store>().event("Envio anticipado pendiente; el audio sigue guardado y se reintentara al detener.");
                            }
                            completed.store(true, Ordering::SeqCst);
                            return Err(e);
                        }
                    }
                    if signal.load(Ordering::SeqCst) {
                        completed.store(true, Ordering::SeqCst);
                        return Ok(());
                    }
                    let work = crate::incremental::run_notified(dir, signal.clone(), wake_worker.clone());
                    tokio::pin!(work);
                    let result = tokio::select! {
                        result = &mut work => result,
                        _ = async {
                            loop {
                                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                                let state = view.snapshot();
                                if state.session != session || state.phase == "error" {
                                    signal.store(true, Ordering::SeqCst);
                                    wake_worker.notify_one();
                                    break;
                                }
                            }
                        } => work.await,
                    };
                    if result.is_err() && !signal.load(Ordering::SeqCst) {
                        let _ = app_copy.state::<Store>().event("Envio anticipado pendiente; el audio sigue guardado y se reintentara al detener.");
                    }
                    completed.store(true, Ordering::SeqCst);
                    result
                });
                let mut jobs = engine.live.lock().map_err(|_| "Cola ocupada")?;
                jobs.retain(|_, job| !job.done.load(Ordering::SeqCst));
                jobs.insert(id, crate::incremental::Live { stop, wake, done, task });
            }
            // Keep target capture running in the background and join it lazily at paste
            // time so UIA/AX queries add zero latency to dictation start.
            *engine.paste_target_pending.lock().map_err(|_| "Destino ocupado")? = target;
            crate::sounds::play(&settings, false);
        }
        "pause" => {
            engine.recorder.pause()?;
        }
        "dismiss" => {
            // During a take only the notice goes; the recorder stays on screen.
            if ["recording", "paused", "processing"].contains(&state.phase.as_str()) {
                engine.recorder.change(|s| s.error.clear());
                return Ok(());
            }
            dismiss_error(app, engine);
            return Ok(());
        }
        "mute" => {
            if !["recording", "paused"].contains(&state.phase.as_str()) {
                return Err("No hay grabacion activa".into());
            }
            if state.muted {
                system_audio::restore(&engine.mute_journal)?;
            } else {
                system_audio::mute(&engine.mute_journal)?;
            }
            engine.recorder.change(|s| s.muted = !state.muted);
        }
        "stop" | "save" | "cancel" => {
            // People release the shortcut while still finishing the last word; the
            // capture worker runs every 10 ms, so keep a real 250 ms tail or the last
            // phrase never reaches the recorder (affected every transcriber before).
            if action == "stop" {
                crate::trace::begin();
                // A long take outlives the pooled connection: reopen it during the tail.
                // Claude opens its own dictation socket instead of an HTTP connection.
                let streaming = engine.claude_stream.lock().ok().is_some_and(|slot| {
                    slot.as_ref().is_some_and(|(sid, _)| *sid == state.session)
                });
                if let Ok(s) = app.state::<Store>().get::<Settings>("settings") {
                    if s.transcription_engine != "local" && !streaming {
                        let take = ["recording", "paused"].contains(&state.phase.as_str());
                        let preconnected = take
                            && app
                                .state::<Store>()
                                .get::<Vec<Rule>>("rules")
                                .is_ok_and(|rules| crate::cli_stt::preconnect_claude(&s, &rules));
                        if !preconnected {
                            groq::warm_for(&s);
                        }
                    }
                }
            }
            if action == "stop" && state.phase == "recording" {
                std::thread::sleep(std::time::Duration::from_millis(250));
                crate::trace::mark("cola");
            }
            let result = engine.recorder.stop();
            crate::trace::mark("microfono cerrado");
            {
                let live = engine.live.lock().map_err(|_| "Cola ocupada")?;
                if let Some(job) = live.get(&state.session) {
                    job.stop.store(true, Ordering::SeqCst);
                    job.wake.notify_one();
                }
                // An already-sent request may finish caching, but never publishes
                // or pastes anything after save/cancel.
            }
            engine.restore();
            let id = result?;
            crate::sounds::play(&app.state::<Store>().get::<Settings>("settings")?, true);
            if action == "stop" {
                schedule(app.clone(), &engine, id, true)?;
            } else {
                if let Ok(mut slot) = engine.local_stream.lock() {
                    if let Some((_, mut stream)) = slot.take() {
                        stream.abort();
                    }
                }
                if let Ok(mut slot) = engine.claude_stream.lock() {
                    if let Some((_, mut stream)) = slot.take() {
                        stream.abort();
                    }
                }
                *engine
                    .paste_target_pending
                    .lock()
                    .map_err(|_| "Destino ocupado")? = None;
                if action == "cancel" {
                    let dir = audio::session_dir(&engine.recorder.root, &id)?;
                    audio::write_new_fast(&dir.join("cancelled.json"), b"{\"cancelled\":true}")?;
                    engine.recorder.change(|s| {
                        s.phase = "idle".into();
                        s.seconds = 0.;
                        s.text.clear();
                    });
                    hide_recorder_async(app);
                }
            }
        }
        _ => return Err("Accion no valida".into()),
    }
    engine.recorder.notify();
    Ok(())
}
/// The floating recorder is visible and shows an error while no take is running.
fn error_on_screen(app: &tauri::AppHandle, state: &RecordingState) -> bool {
    !state.error.is_empty()
        && !["recording", "paused", "processing"].contains(&state.phase.as_str())
        && app
            .get_webview_window("recorder")
            .and_then(|window| window.is_visible().ok())
            .unwrap_or(false)
}
/// Clears the error shown by the recorder and hides it. A failed take keeps its
/// audio and its entry in the history; only the notice goes away.
fn dismiss_error(app: &tauri::AppHandle, engine: &Engine) {
    engine.recorder.change(|s| {
        s.error.clear();
        if s.phase == "error" {
            s.phase = "idle".into();
        }
        s.progress.clear();
    });
    hide_recorder_async(app);
}
fn hide_recorder(app: &tauri::AppHandle) {
    if take_active(app) {
        return;
    }
    if let Some(window) = app.get_webview_window("recorder") {
        let _ = crate::floating_window::hide_passive(&window);
        crate::set_webview_visible(&window, false);
    }
}
// On Windows the floating recorder uses WS_EX_NOACTIVATE, so hiding it does not
// need to block paste on a synchronous main-thread roundtrip. Enqueueing the hide
// directly on the main thread preserves FIFO ordering with any subsequent show_passive.
#[cfg(target_os = "windows")]
fn hide_recorder_async(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("recorder") {
        let window_copy = window.clone();
        let app_copy = app.clone();
        let _ = window.run_on_main_thread(move || {
            // Decided here, at the last moment: a take that started after this hide was
            // requested (a queued start, or a shortcut pressed right as the previous take
            // finished) must keep its recorder on screen.
            if take_active(&app_copy) {
                return;
            }
            if let Ok(raw) = window_copy.hwnd() {
                use windows::Win32::{
                    Foundation::HWND,
                    Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn},
                    UI::WindowsAndMessaging::{
                        SetWindowPos, ShowWindow, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE,
                        SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
                    },
                };
                let hwnd = HWND(raw.0);
                unsafe {
                    let empty = CreateRectRgn(0, 0, 0, 0);
                    if !empty.0.is_null() && SetWindowRgn(hwnd, Some(empty), false) == 0 {
                        let _ = DeleteObject(empty.into());
                    }
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        0,
                        0,
                        0,
                        0,
                        SWP_HIDEWINDOW
                            | SWP_NOMOVE
                            | SWP_NOSIZE
                            | SWP_NOZORDER
                            | SWP_NOACTIVATE,
                    );
                }
            }
            let _ = window_copy.hide();
            crate::set_webview_visible(&window_copy, false);
        });
    }
}
#[cfg(not(target_os = "windows"))]
fn hide_recorder_async(app: &tauri::AppHandle) {
    hide_recorder(app);
}
/// A take is recording or paused: its recorder must stay on screen.
pub(crate) fn take_active(app: &tauri::AppHandle) -> bool {
    app.try_state::<Engine>().is_some_and(|engine| {
        ["recording", "paused"].contains(&engine.recorder.snapshot().phase.as_str())
    })
}
fn hide_after_completion(live_dictation: bool, state: &RecordingState) -> bool {
    live_dictation && state.phase == "done" && state.error.is_empty()
}
fn spawn_autostop_watcher(
    app: tauri::AppHandle,
    recorder: Recorder,
    session_id: String,
    secs: f64,
) {
    tauri::async_runtime::spawn(async move {
        let mut detector = crate::autostop::AutoStop::new(secs);
        if !detector.enabled() {
            return;
        }
        let mut last = std::time::Instant::now();
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let now = std::time::Instant::now();
            let dt = now.duration_since(last).as_secs_f64();
            last = now;
            let snap = recorder.snapshot();
            if snap.session != session_id {
                break;
            }
            match snap.phase.as_str() {
                "recording" => {
                    if detector.push_peak(snap.level, dt) {
                        let app_stop = app.clone();
                        let expected = session_id.clone();
                        let _ = tauri::async_runtime::spawn_blocking(move || {
                            // Same preconditions as a manual stop: never race an update install.
                            let Ok(_updating) = crate::updates::work(&app_stop) else {
                                return;
                            };
                            let engine = app_stop.state::<Engine>();
                            let Ok(_guard) = engine.gate.lock() else {
                                return;
                            };
                            let current = engine.recorder.snapshot();
                            if current.session == expected
                                && current.phase == "recording"
                                && !engine.processing.load(Ordering::SeqCst)
                            {
                                let _ = control_locked(
                                    &app_stop,
                                    &engine,
                                    &current,
                                    "stop",
                                    std::time::Instant::now(),
                                    None,
                                );
                            }
                        })
                        .await;
                        break;
                    }
                }
                // Silence while paused is not "after speaking": resume starts a fresh count.
                "paused" => detector.pause(),
                _ => break,
            }
        }
    });
}
/// Logs how long the microphone took to open and to deliver its first audio after the shortcut.
/// Speech before the first audio is not recorded, so this is the delay the user feels at the start.
fn log_microphone_latency(app: tauri::AppHandle, state: Arc<std::sync::Mutex<RecordingState>>, pressed: std::time::Instant) {
    let opened = pressed.elapsed().as_millis();
    let _ = std::thread::Builder::new().name("whispera-mic-latency".into()).spawn(move || {
        let deadline = pressed + std::time::Duration::from_secs(5);
        let first = loop {
            if state.lock().unwrap_or_else(|e| e.into_inner()).seconds > 0.0 { break Some(pressed.elapsed().as_millis()); }
            if std::time::Instant::now() > deadline { break None; }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let first = first.map_or("sin audio en 5 s".to_owned(), |ms| format!("primer audio en {ms} ms"));
        let _ = app.state::<Store>().event(&format!("Grabacion: microfono abierto en {opened} ms; {first}"));
    });
}
/// What the floating recorder must react to at once; timer and level changes are left to its poll.
fn recording_signal(state: &RecordingState) -> (String, bool, String, bool) {
    (state.phase.clone(), state.muted, state.session.clone(), state.error.is_empty())
}
/// The recorder window polls every 250 ms, which delayed its reaction to the dictation shortcut.
/// Every phase/mute/session/error transition notifies `recorder.signal` directly, so this
/// thread sleeps purely on the condvar (0 idle wakeups/sec) and reacts immediately on change.
pub fn watch_recorder(app: tauri::AppHandle) {
    let _ = std::thread::Builder::new()
        .name("whispera-recorder-watch".into())
        .spawn(move || {
            let (signal_cv, state_arc) = {
                let engine = app.state::<Engine>();
                (engine.recorder.signal.clone(), engine.recorder.state.clone())
            };
            let mut seen_seq = *signal_cv.0.lock().unwrap_or_else(|e| e.into_inner());
            let mut last = {
                let state = state_arc.lock().unwrap_or_else(|e| e.into_inner());
                recording_signal(&state)
            };
            loop {
                {
                    let (lock, cvar) = &*signal_cv;
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while *guard == seen_seq {
                        guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                    }
                    seen_seq = *guard;
                }
                let signal = {
                    let state = state_arc.lock().unwrap_or_else(|e| e.into_inner());
                    recording_signal(&state)
                };
                if signal != last {
                    let _ = tauri::Emitter::emit_to(&app, "recorder", "recording-changed", ());
                    last = signal;
                }
            }
        });
}
/// The realistic 3D folder plays a short closing animation after a dictation; keep the
/// recorder visible for it. Other artworks hide immediately, as before.
fn completion_hide_delay(artwork: &str) -> Option<std::time::Duration> {
    (artwork == "realistic").then(|| std::time::Duration::from_millis(1600))
}
fn schedule(
    app: tauri::AppHandle,
    engine: &Engine,
    id: String,
    live_dictation: bool,
) -> Result<(), String> {
    if engine.processing.swap(true, Ordering::SeqCst) {
        return Err("Ya hay una transcripcion en curso".into());
    }
    let audio_seconds = engine.recorder.snapshot().seconds;
    let pending_target = if live_dictation {
        engine.paste_target_pending.lock().ok().and_then(|mut p| p.take())
    } else {
        None
    };
    engine.recorder.change(|s| {
        s.phase = "processing".into();
        s.session = id.clone();
        s.error.clear();
        s.text.clear();
        s.progress = "Preparando audio".into();
    });
    tauri::async_runtime::spawn(async move {
        // Cleared on every exit, a panic included: a flag left set would refuse
        // every later dictation until Whispera restarts.
        let processing = Processing { app: app.clone(), session: id.clone() };
        let processing_started = std::time::Instant::now();
        let result = transcribe(&app, &id).await;
        crate::trace::mark("texto listo");
        let text_ready_ms = processing_started.elapsed().as_millis();
        let engine = app.state::<Engine>();
        match result {
            Ok((text, settings)) => {
                let mode = take_mode(&id);
                let options = crate::dictation_options::load(&app.state::<Store>());
                // With default options this is exactly `auto_paste`; a mode or an app rule
                // may also ask for a paste, decided once the destination is known.
                let pasting = live_dictation
                    && !text.trim().is_empty()
                    && crate::dictation_options::may_deliver(&options, settings.auto_paste, mode);
                // The text reaches its destination while it is saved, not after: the
                // history and its files are synced to disk, which takes the longest
                // exactly when the machine is busy.
                let saving = {
                    let (app, id, text) = (app.clone(), id.clone(), text.clone());
                    let copy = settings.auto_copy && !pasting;
                    tauri::async_runtime::spawn_blocking(move || persist(&app, &id, &text, copy))
                };
                if pasting {
                    hide_recorder_async(&app);
                    let app_copy = app.clone();
                    let value = text.clone();
                    let (auto_paste, auto_copy) = (settings.auto_paste, settings.auto_copy);
                    let pasted = tauri::async_runtime::spawn_blocking(move || {
                        // Resolve target capture lazily right before pasting.
                        let target = pending_target.and_then(|target| match target {
                            PasteTarget::Capturing(handle) => handle.join().ok().flatten(),
                            PasteTarget::Captured(target) => Some(target),
                        });
                        crate::delivery::deliver(&app_copy, target, &value, mode, auto_paste, auto_copy)
                    })
                    .await
                    .map_err(|e| crate::delivery::Failure { message: e.to_string(), copied: false, had_target: false })
                    .and_then(|r| r);
                    // With nowhere to paste, the text simply stays on the clipboard and the
                    // recorder closes as usual. It reopens when even copying failed and,
                    // unless turned off, when a known destination refused the paste or a
                    // requested Enter was not sent, so the text is never lost silently.
                    let attention = match pasted {
                        Ok(report) => report.notice.inspect(|notice| {
                            let _ = app.state::<Store>().event(notice);
                        }).filter(|_| options.notify_delivery_failure),
                        Err(failure) => {
                            let _ = app.state::<Store>().event(&failure.message);
                            (!failure.copied || (failure.had_target && options.notify_delivery_failure))
                                .then_some(failure.message)
                        }
                    };
                    if let Some(message) = attention {
                        engine.recorder.change(|s| s.error = message);
                        if let Some(window) = app.get_webview_window("recorder") {
                            crate::set_webview_visible(&window, true);
                            let _ = crate::floating_window::show_passive(&window);
                            let _ = tauri::Emitter::emit_to(&app, "recorder", "recorder-shown", ());
                        }
                    }
                }
                let pasted_ms = processing_started.elapsed().as_millis().saturating_sub(text_ready_ms);
                // A take with no speech (pressed by mistake) keeps the previous
                // transcription as "the last one": nothing is copied or replaced.
                // Mark "done" and release `processing` before awaiting background disk
                // persistence (`sync_all`) so the next dictation can start immediately.
                engine.recorder.change(|s| {
                    s.phase = "done".into();
                    if !text.trim().is_empty() {
                        s.text = text;
                    }
                    s.progress.clear();
                });
                let should_hide = hide_after_completion(live_dictation, &engine.recorder.snapshot());
                let stages = crate::trace::finish();
                // Hand off a queued take before awaiting the disk writes.
                drop(processing);
                if should_hide {
                    let artwork = app.state::<Store>().get::<Settings>("settings").map(|s| s.dictation_artwork).unwrap_or_default();
                    match completion_hide_delay(&artwork) {
                        None => hide_recorder_async(&app),
                        Some(delay) => {
                            // Let the folder finish its closing animation; skip the hide if a new take started.
                            let app = app.clone();
                            let id = id.clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(delay);
                                let state = app.state::<Engine>().recorder.snapshot();
                                if state.session == id && hide_after_completion(true, &state) {
                                    hide_recorder(&app);
                                }
                            });
                        }
                    }
                }
                let _ = app.state::<Store>().event(&format!("Dictado: {audio_seconds:.1} s de audio; texto listo en {text_ready_ms} ms; copia/pegado en {pasted_ms} ms"));
                if !stages.is_empty() {
                    let _ = app.state::<Store>().event(&format!("Dictado, etapas desde el atajo (ms): {stages}"));
                }
                if let Err(e) = saving.await.map_err(|e| e.to_string()).and_then(|r| r) {
                    let _ = app.state::<Store>().event(&e);
                    engine.recorder.change(|s| {
                        if s.session == id {
                            s.error = e;
                        }
                    });
                }
            }
            Err(e) => {
                crate::trace::finish();
                let _ = app.state::<Store>().event(&e);
                engine.recorder.change(|s| {
                    s.phase = "error".into();
                    s.error = e;
                    s.progress.clear();
                });
            }
        }
    });
    Ok(())
}
struct Processing {
    app: tauri::AppHandle,
    session: String,
}
impl Drop for Processing {
    fn drop(&mut self) {
        let app = self.app.clone();
        let session = self.session.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let engine = app.state::<Engine>();
            let mut show = false;
            engine.finish_processing(&session, |state, queued| {
                let result = crate::updates::work(&app).and_then(|_work| {
                    control_locked(&app, &engine, state, "start", queued.pressed, queued.target.map(PasteTarget::Captured))
                });
                if let Err(error) = result {
                    engine.recorder.change(|s| s.error = error);
                }
                show = true;
            });
            if show {
                let _ = crate::show_recorder(app.clone());
            }
        });
    }
}
/// The transcript and its bookkeeping, synced to disk. `copy` leaves the text in the
/// clipboard when no paste is going to put it there.
fn persist(app: &tauri::AppHandle, id: &str, text: &str, copy: bool) -> Result<(), String> {
    let engine = app.state::<Engine>();
    let dir = audio::session_dir(&engine.recorder.root, id)?;
    let result = dir.join("result.txt");
    if !result.exists() {
        audio::write_new(&result, text.as_bytes())?;
    }
    if !text.trim().is_empty() { app.state::<Store>().append_once(id, text)?; }
    if copy && !text.trim().is_empty() {
        crate::library::hold_collection(std::time::Duration::from_millis(400));
        let mut copied = false;
        for attempt in 0..8 {
            if app.clipboard().write_text(text).is_ok() {
                copied = true;
                break;
            }
            if attempt < 7 {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
        if !copied {
            engine.recorder.change(|s| {
                if s.session == id {
                    s.error = "Texto guardado; no se pudo copiar automaticamente.".into();
                }
            });
        }
    }
    // Durable sync of session metadata and audio happens here asynchronously,
    // off the start/stop critical path.
    for name in ["session.json", "audio.pcm"] {
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open(dir.join(name)) {
            let _ = file.sync_all();
        }
    }
    if !dir.join("completed.json").exists() {
        audio::write_new(&dir.join("completed.json"), b"{\"done\":true}")?;
    }
    app.state::<Store>()
        .event("Grabacion transcrita y guardada")
}
async fn transcribe(app: &tauri::AppHandle, id: &str) -> Result<(String, Settings), String> {
    let engine = app.state::<Engine>();
    let dir = audio::session_dir(&engine.recorder.root, id)?;
    let settings: Settings = app.state::<Store>().get("settings")?;
    let rules: Vec<Rule> = app.state::<Store>().get("rules")?;
    let live = {
        let mut pending = engine.live.lock().map_err(|_| "Cola ocupada")?;
        pending.remove(id)
    };
    if let Some(job) = live {
        job.stop.store(true, Ordering::SeqCst);
        job.wake.notify_one();
        // Missing/failed parts are retried below from the durable PCM.
        let _ = job.task.await;
    }
    let local_stream = engine
        .local_stream
        .lock()
        .ok()
        .and_then(|mut slot| {
            if slot.as_ref().is_some_and(|(sid, _)| sid == id) {
                slot.take().map(|(_, s)| s)
            } else {
                None
            }
        });
    if let Some(mut stream) = local_stream {
        let streamed = tauri::async_runtime::spawn_blocking(move || stream.finish())
            .await
            .ok()
            .flatten();
        if let Some(raw_streamed) = streamed {
            if !raw_streamed.trim().is_empty() {
                crate::trace::mark("stream local");
                let final_text = groq::corrections(&raw_streamed, &rules);
                return Ok((final_text, settings));
            }
        }
    }
    let claude_stream = engine.claude_stream.lock().ok().and_then(|mut slot| {
        if slot.as_ref().is_some_and(|(sid, _)| sid == id) {
            slot.take().map(|(_, s)| s)
        } else {
            None
        }
    });
    if let Some(mut stream) = claude_stream {
        if let Some(raw_streamed) = stream.finish().await {
            crate::trace::mark("claude en vivo");
            // Same cleanup the uploaded path applies to every provider's answer.
            let vocab: Vec<String> = rules
                .iter()
                .filter(|r| r.enabled && !r.target.trim().is_empty())
                .map(|r| r.target.trim().to_owned())
                .collect();
            let cleaned = crate::local_cleanup::clean_transcript(&raw_streamed, &vocab, settings.spoken_formatting);
            return Ok((groq::corrections(&cleaned, &rules), settings));
        }
    }
    // The incremental plan freezes the remote settings chosen when the take started.
    // If the local engine is selected now (finish or retry), never resume those uploads:
    // transcribe the durable PCM on this device instead.
    let local_now = settings.transcription_engine == "local";
    let text = if !local_now && crate::incremental::enabled(&dir) {
        crate::incremental::finish(&dir).await?
    } else {
        let target = dir.clone();
        let trim = settings.trim_silence;
        let parts = tauri::async_runtime::spawn_blocking(move || {
            audio::materialize_memory(&target, 16_000_000, trim)
        })
        .await
        .map_err(|e| e.to_string())??;
        crate::trace::mark("audio en memoria");
        let total = parts.len();
        let mut texts = vec![];
        for (index, part) in parts.into_iter().enumerate() {
            engine
                .recorder
                .change(|s| s.progress = format!("Parte {} de {}", index + 1, total));
            let cache = dir.join(format!("part-{index:04}.txt"));
            let text = if cache.exists() {
                std::fs::read_to_string(&cache).map_err(|e| e.to_string())?
            } else {
                let text = match part {
                    Some(wav) => groq::transcribe_raw_wav_bytes(wav, &settings, &rules).await?,
                    None => String::new(),
                };
                let cache_bytes = text.as_bytes().to_vec();
                tauri::async_runtime::spawn_blocking(move || {
                    let _ = audio::write_new_fast(&cache, &cache_bytes);
                });
                text
            };
            texts.push(text);
        }
        groq::corrections(&texts.join("\n\n"), &rules)
    };
    Ok((text, settings))
}
#[tauri::command]
pub async fn retry_recording(id: String, app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _updating = crate::updates::work(&app)?;
        let engine = app.state::<Engine>();
        let _guard = engine.gate.lock().map_err(|_| "Motor ocupado")?;
        if ["recording", "paused", "processing"].contains(&engine.recorder.snapshot().phase.as_str()) {
            return Err("Finaliza la grabacion actual primero".into());
        }
        audio::session_dir(&engine.recorder.root, &id)?;
        schedule(app.clone(), &engine, id, false)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
pub fn copy_recording(app: tauri::AppHandle) -> Result<(), String> {
    let text = app.state::<Engine>().recorder.snapshot().text;
    if text.is_empty() {
        return Err("No hay texto para copiar".into());
    }
    app.clipboard().write_text(text).map_err(|e| e.to_string())
}
#[tauri::command]
pub async fn reveal_recording(id: String, app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let engine = app.state::<Engine>();
        let _guard = engine.gate.lock().map_err(|_| "Motor ocupado")?;
        if ["recording", "paused", "processing"]
            .contains(&engine.recorder.snapshot().phase.as_str())
        {
            return Err("Espera a que termine el proceso actual".into());
        }
        let dir = audio::session_dir(&engine.recorder.root, &id)?;
        audio::materialize(&dir, 16_000_000)?;
        crate::platform::open_directory(&dir)
    })
    .await
    .map_err(|e| e.to_string())?
}
pub fn shutdown(app: &tauri::AppHandle) {
    let engine = app.state::<Engine>();
    // Quitting or updating must still finish the recording if a worker panicked.
    let _guard = engine.gate.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(mut slot) = engine.local_stream.lock() {
        if let Some((_, mut stream)) = slot.take() {
            stream.abort();
        }
    }
    if let Ok(mut slot) = engine.claude_stream.lock() {
        if let Some((_, mut stream)) = slot.take() {
            stream.abort();
        }
    }
    if ["recording", "paused"].contains(&engine.recorder.snapshot().phase.as_str()) {
        let _ = engine.recorder.stop();
    }
    engine.restore();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn take_mode_belongs_to_its_session_only() {
        *TAKE_MODE.lock().unwrap() = Some(("hold-take".into(), TakeMode::Hold));
        // Another session (a queued take, a recorder button) is a plain toggle and keeps
        // the entry for the take it belongs to.
        assert_eq!(take_mode("other"), TakeMode::Toggle);
        assert_eq!(take_mode("hold-take"), TakeMode::Hold);
        // Consumed once: a retry of the same take never sends or edits again.
        assert_eq!(take_mode("hold-take"), TakeMode::Toggle);
    }
    #[test]
    fn recorder_signal_tracks_phase_mute_session_and_errors_but_not_the_timer() {
        let base = RecordingState { phase: "recording".into(), session: "a".into(), ..Default::default() };
        let mut ticked = base.clone();
        ticked.seconds = base.seconds + 1.0;
        assert_eq!(recording_signal(&base), recording_signal(&ticked));
        for change in [
            |s: &mut RecordingState| s.phase = "processing".into(),
            |s: &mut RecordingState| s.muted = !s.muted,
            |s: &mut RecordingState| s.session = "b".into(),
            |s: &mut RecordingState| s.error = "Microfono desconectado".into(),
        ] {
            let mut changed = base.clone();
            change(&mut changed);
            assert_ne!(recording_signal(&base), recording_signal(&changed));
        }
    }
    #[test]
    fn only_the_realistic_folder_delays_hiding_for_its_closing_animation() {
        assert_eq!(completion_hide_delay("realistic"), Some(std::time::Duration::from_millis(1600)));
        assert_eq!(completion_hide_delay("original"), None);
        assert_eq!(completion_hide_delay("metallic"), None);
        assert_eq!(completion_hide_delay(""), None);
    }
    #[test]
    fn shortcut_during_transcription_queues_a_take_but_ignores_double_taps() {
        let now = std::time::Instant::now();
        // Never stopped by the shortcut (button, cancel): queue.
        assert!(queue_start_while_processing(None, now));
        // Pressed again right after stopping: a double tap, not a new take.
        assert!(!queue_start_while_processing(Some(now - std::time::Duration::from_millis(150)), now));
        // Pressed while the previous take is still transcribing: start it when it ends.
        assert!(queue_start_while_processing(Some(now - std::time::Duration::from_millis(900)), now));
    }
    #[test]
    fn queued_take_is_consumed_by_its_session_before_a_concurrent_shortcut() {
        let root = std::env::temp_dir().join(format!("whispera-queued-take-{}", uuid::Uuid::new_v4()));
        let engine = Engine::new(root.clone()).unwrap();
        engine.processing.store(true, Ordering::SeqCst);
        engine.recorder.change(|s| {
            s.session = "finishing".into();
            s.phase = "done".into();
        });
        let pressed = std::time::Instant::now();
        #[cfg(windows)]
        let target = Some(crate::paste::Target::fixture(2));
        #[cfg(not(windows))]
        let target = None;
        let (enter, entered) = std::sync::mpsc::channel();
        let (ready, queued) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                enter.send(()).unwrap();
                let _gate = engine.gate.lock().unwrap();
                assert!(engine.processing.load(Ordering::SeqCst));
                engine.queue_take(pressed, || target).unwrap();
                engine.queue_take(pressed, || panic!("a repeat replaced the original target")).unwrap();
                ready.send(()).unwrap();
            });
            entered.recv().unwrap();
            queued.recv().unwrap();
            engine.finish_processing("older", |_, _| panic!("old completion consumed the queued take"));
            assert!(engine.queued_start.lock().unwrap().is_some());

            let (attempt, attempting) = std::sync::mpsc::channel();
            let (start_race, race) = std::sync::mpsc::channel();
            let engine_ref = &engine;
            let shortcut = scope.spawn(move || {
                race.recv().unwrap();
                let blocked = engine_ref.gate.try_lock().is_err();
                attempt.send(blocked).unwrap();
                let _gate = engine_ref.gate.lock().unwrap();
                engine_ref.recorder.snapshot().session
            });
            engine.finish_processing("finishing", |state, queued| {
                assert_eq!(state.session, "finishing");
                assert_eq!(queued.pressed, pressed);
                #[cfg(windows)]
                assert_eq!(queued.target, target);
                #[cfg(not(windows))]
                assert!(queued.target.is_none());
                start_race.send(()).unwrap();
                assert!(attempting.recv().unwrap());
                engine.recorder.change(|s| {
                    s.session = "next".into();
                    s.phase = "recording".into();
                });
            });
            assert_eq!(shortcut.join().unwrap(), "next");
        });
        assert!(!engine.processing.load(Ordering::SeqCst));
        assert!(engine.queued_start.lock().unwrap().is_none());
        engine.finish_processing("finishing", |_, _| panic!("queued take ran twice"));
        drop(engine);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn completed_dictation_hides_but_processing_and_errors_stay_visible() {
        let mut state = RecordingState {
            phase: "done".into(),
            ..Default::default()
        };
        assert!(hide_after_completion(true, &state));
        assert!(!hide_after_completion(false, &state));
        state.error = "Clipboard failed".into();
        assert!(!hide_after_completion(true, &state));
        state.error.clear();
        for phase in ["idle", "recording", "paused", "processing", "error"] {
            state.phase = phase.into();
            assert!(!hide_after_completion(true, &state));
        }
    }
}
