//! RAM guard. Waits on Windows' low-memory notification (a kernel event: no CPU while
//! idle) and checks free RAM on a slow timeout. Under pressure, or on request, it releases
//! what nobody is using: the local model and Silero VAD, hidden WebView2 windows, and
//! SQLite caches. It also reports what the whole process tree (Rust + WebView2) costs.
use crate::storage::{Settings, Store};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
    time::{Duration, Instant},
};
use tauri::Manager;

/// Below this much free RAM Windows is close to paging the dictation path out.
pub const LOW_AVAILABLE_MB: u64 = 2048;
/// …or below this share of the installed RAM, whichever comes first.
pub const LOW_AVAILABLE_PERCENT: u64 = 12;
/// Free RAM under which the local model is dropped as soon as a transcription ends.
pub const CRITICAL_AVAILABLE_MB: u64 = 1536;
/// Longest the guard sleeps between free-RAM checks (it wakes earlier on the kernel signal).
const POLL: Duration = Duration::from_secs(30);
/// Pressure releases are not repeated faster than this while memory stays low.
const RELEASE_COOLDOWN: Duration = Duration::from_secs(120);
/// A hidden Settings or details window left alive by any path goes after this long.
const HIDDEN_WINDOW_RELEASE: Duration = Duration::from_secs(30);

static APP: OnceLock<tauri::AppHandle> = OnceLock::new();
static LOW_MEMORY_MODE: AtomicBool = AtomicBool::new(false);
static PRESSURE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemMemory {
    pub total_mb: u64,
    pub available_mb: u64,
}

/// Pure policy: pressure when Windows signals it or free RAM crosses either threshold.
pub fn under_pressure(memory: SystemMemory, kernel_low: bool) -> bool {
    kernel_low
        || (memory.total_mb > 0
            && (memory.available_mb < LOW_AVAILABLE_MB
                || memory.available_mb.saturating_mul(100) < memory.total_mb.saturating_mul(LOW_AVAILABLE_PERCENT)))
}

#[cfg(windows)]
pub fn system_memory() -> Option<SystemMemory> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some(SystemMemory {
        total_mb: status.ullTotalPhys / 1_048_576,
        available_mb: status.ullAvailPhys / 1_048_576,
    })
}
#[cfg(not(windows))]
pub fn system_memory() -> Option<SystemMemory> {
    None
}

#[cfg(windows)]
mod kernel {
    use std::sync::OnceLock;
    use windows::Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0},
        System::{
            Memory::{CreateMemoryResourceNotification, LowMemoryResourceNotification, QueryMemoryResourceNotification},
            Threading::WaitForSingleObject,
        },
    };
    /// The notification handle lives for the whole process; stored as an integer to be `Sync`.
    static HANDLE_VALUE: OnceLock<Option<isize>> = OnceLock::new();
    fn handle() -> Option<HANDLE> {
        let value = *HANDLE_VALUE.get_or_init(|| {
            unsafe { CreateMemoryResourceNotification(LowMemoryResourceNotification) }
                .ok()
                .map(|h| h.0 as isize)
        });
        value.map(|v| HANDLE(v as _))
    }
    /// Current state of Windows' low-memory signal.
    pub fn low() -> bool {
        let Some(handle) = handle() else { return false; };
        let mut state = windows::core::BOOL(0);
        unsafe { QueryMemoryResourceNotification(handle, &mut state) }.is_ok() && state.as_bool()
    }
    /// Blocks until Windows signals low memory or `timeout` passes. The object stays
    /// signalled while memory is low, so callers must not loop on it without a pause.
    pub fn wait(timeout: std::time::Duration) -> bool {
        match handle() {
            Some(handle) => unsafe { WaitForSingleObject(handle, timeout.as_millis().min(u32::MAX as u128) as u32) == WAIT_OBJECT_0 },
            None => {
                std::thread::sleep(timeout);
                false
            }
        }
    }
}

/// Windows signals low memory, or free RAM is under the safety threshold.
pub fn is_low_memory() -> bool {
    #[cfg(windows)]
    if kernel::low() {
        return true;
    }
    system_memory().is_some_and(|memory| under_pressure(memory, false))
}
pub fn available_mb() -> Option<u64> {
    system_memory().map(|m| m.available_mb)
}
pub fn low_memory_mode() -> bool {
    LOW_MEMORY_MODE.load(Ordering::SeqCst)
}
/// Mirrors the user's Light mode (`settings.low_memory_mode`) for every subsystem.
pub fn set_low_memory_mode(enabled: bool) {
    LOW_MEMORY_MODE.store(enabled, Ordering::SeqCst);
    crate::local_asr::set_low_memory_mode(enabled);
}
/// Light mode or real memory pressure: release idle resources on the short timers.
pub fn lean() -> bool {
    low_memory_mode() || PRESSURE.load(Ordering::SeqCst) || is_low_memory()
}
/// A dictation is recording or paused right now.
pub fn take_in_progress() -> bool {
    APP.get().is_some_and(crate::engine::take_active)
}
/// An engine action (a dictation starting or stopping) holds the gate: a model preload
/// requested now is part of a dictation the user started, not speculative.
pub fn dictation_requested() -> bool {
    APP.get().is_some_and(|app| {
        app.try_state::<crate::engine::Engine>()
            .is_some_and(|engine| engine.gate.try_lock().is_err())
    })
}
fn audio_busy(app: &tauri::AppHandle) -> bool {
    app.try_state::<crate::engine::Engine>().is_some_and(|engine| {
        crate::health::busy(&engine.recorder.snapshot().phase) || engine.processing.load(Ordering::SeqCst)
    })
}
/// Records a memory event in the user's log (Configuración › Registro) and lifecycle.log.
pub fn note(message: &str) {
    crate::lifecycle::record(message);
    if let Some(store) = APP.get().and_then(|app| app.try_state::<Store>()) {
        let _ = store.event(message);
    }
}

/// Why a hidden window may go now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    /// Windows is short of RAM, or the user asked from Settings: everything hidden goes.
    Pressure,
    /// Periodic deep-idle sweep: only windows that stayed hidden past their timer.
    Sweep,
}

/// Pure policy for the periodic sweep: which hidden window has been idle long enough.
/// The recorder, capture editors, tray menu and clipboard panel have their own
/// generation-cancelled timers; the sweep catches windows hidden by any other path.
pub fn sweep_due(label: &str, hidden_for: Duration) -> bool {
    matches!(label, "main" | "details") && hidden_for >= HIDDEN_WINDOW_RELEASE
}

fn hidden(window: &tauri::WebviewWindow) -> bool {
    !crate::floating_window::on_screen(window)
}

/// Destroys one hidden, inactive WebView window. Returns whether it is going away.
fn release_window(app: &tauri::AppHandle, label: &str, window: &tauri::WebviewWindow, reason: Release) -> bool {
    if crate::lifecycle::is_retiring(label) || !hidden(window) {
        return false;
    }
    match label {
        "recorder" => crate::release_recorder(app, None, reason == Release::Pressure),
        "tray-menu" => crate::tray::release(app),
        "library" => {
            !app.state::<crate::library::Library>().is_open_requested()
                && !window.is_visible().unwrap_or(true)
                && crate::lifecycle::retire(window)
        }
        "main" | "details" => crate::lifecycle::retire(window),
        label if crate::lifecycle::capture_window(label) => crate::screen::release_idle_window(app, window),
        _ => false,
    }
}

/// Releases the local model, every hidden idle WebView and SQLite caches. Returns what went.
pub fn release_idle(app: &tauri::AppHandle) -> Vec<String> {
    let mut released = Vec::new();
    if !audio_busy(app) && crate::local_asr::release_if_idle() {
        released.push("modelo local".to_string());
    }
    let mut windows: Vec<_> = app.webview_windows().into_iter().collect();
    windows.sort_by(|a, b| a.0.cmp(&b.0));
    for (label, window) in windows {
        if release_window(app, &label, &window, Release::Pressure) {
            released.push(label);
        }
    }
    if let Some(store) = app.try_state::<Store>() {
        store.shrink_memory();
    }
    released
}

/// Deep-idle sweep: windows that stayed hidden past their timer (see `sweep_due`).
#[cfg_attr(not(windows), allow(dead_code))]
fn sweep(app: &tauri::AppHandle, hidden_since: &mut HashMap<String, Instant>) -> Vec<String> {
    let now = Instant::now();
    let windows = app.webview_windows();
    hidden_since.retain(|label, _| windows.contains_key(label));
    let mut released = Vec::new();
    for (label, window) in windows {
        if !matches!(label.as_str(), "main" | "details") {
            continue;
        }
        if !hidden(&window) {
            hidden_since.remove(&label);
            continue;
        }
        let since = *hidden_since.entry(label.clone()).or_insert(now);
        if sweep_due(&label, now.duration_since(since)) && release_window(app, &label, &window, Release::Sweep) {
            hidden_since.remove(&label);
            released.push(label);
        }
    }
    released
}

/// Starts the guard thread (Windows) and applies the user's Light mode.
pub fn start(app: &tauri::AppHandle) {
    let _ = APP.set(app.clone());
    let enabled = app
        .try_state::<Store>()
        .and_then(|store| store.get::<Settings>("settings").ok())
        .is_some_and(|settings| settings.low_memory_mode);
    set_low_memory_mode(enabled);
    #[cfg(windows)]
    {
        let app = app.clone();
        let _ = std::thread::Builder::new()
            .name("whispera-memory-guard".into())
            .stack_size(256 * 1024)
            .spawn(move || guard_loop(app));
    }
}

#[cfg(windows)]
fn guard_loop(app: tauri::AppHandle) {
    let mut last_release: Option<Instant> = None;
    let mut hidden_since = HashMap::new();
    loop {
        let signalled = kernel::wait(POLL);
        let memory = system_memory().unwrap_or_default();
        let pressure = under_pressure(memory, signalled || kernel::low());
        let was = PRESSURE.swap(pressure, Ordering::SeqCst);
        if pressure && !was {
            note(&format!(
                "RAM baja: {} MB libres de {} MB. Liberando ventanas y modelo inactivos.",
                memory.available_mb, memory.total_mb
            ));
        } else if !pressure && was {
            note(&format!("RAM normal otra vez: {} MB libres.", memory.available_mb));
        }
        if pressure && last_release.is_none_or(|at| at.elapsed() >= RELEASE_COOLDOWN) {
            last_release = Some(Instant::now());
            let released = release_idle(&app);
            if !released.is_empty() {
                note(&format!("Memoria liberada por RAM baja: {}", released.join(", ")));
            }
        }
        let swept = sweep(&app, &mut hidden_since);
        if !swept.is_empty() {
            crate::lifecycle::record(&format!("Idle WebViews released: {}", swept.join(", ")));
        }
        if signalled {
            // The kernel object stays signalled while memory is low: pause before waiting again.
            std::thread::sleep(POLL);
        }
    }
}

// ---- Renderer crash recovery ---------------------------------------------------------

/// Only an exited renderer is acted on. An unresponsive renderer is left to the UI
/// watchdog (`health.rs`); GPU and utility processes are restarted by WebView2 itself.
#[cfg(windows)]
fn is_render_exit(kind: i32) -> bool {
    kind == webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED.0
}

/// Watches a window's WebView2 renderer. When Windows kills it (typically out of RAM), a
/// hidden window is destroyed (rebuilt on next use) and a visible one is reloaded, at most
/// once per `lifecycle::RELOAD_GUARD`.
#[cfg(windows)]
pub fn watch_renderer(window: &tauri::WebviewWindow) {
    let app = window.app_handle().clone();
    let label = window.label().to_string();
    let _ = window.with_webview(move |webview| unsafe {
        use webview2_com::{Microsoft::Web::WebView2::Win32::COREWEBVIEW2_PROCESS_FAILED_KIND, ProcessFailedEventHandler};
        let Ok(core) = webview.controller().CoreWebView2() else { return; };
        let handler = ProcessFailedEventHandler::create(Box::new(move |_, args| {
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
            if let Some(args) = args {
                args.ProcessFailedKind(&mut kind)?;
            }
            if is_render_exit(kind.0) {
                // The handler runs on the UI thread: only hand the news over.
                let (app, label) = (app.clone(), label.clone());
                let _ = std::thread::Builder::new()
                    .name("whispera-renderer-recovery".into())
                    .spawn(move || renderer_exited(&app, &label));
            }
            Ok(())
        }));
        let mut token = 0i64;
        let _ = core.add_ProcessFailed(&handler, &mut token);
    });
}
#[cfg(not(windows))]
pub fn watch_renderer(_window: &tauri::WebviewWindow) {}

#[cfg_attr(not(windows), allow(dead_code))]
fn renderer_exited(app: &tauri::AppHandle, label: &str) {
    let Some(window) = app.get_webview_window(label) else { return; };
    let in_use = !hidden(&window)
        || (label == "recorder" && take_in_progress())
        || (crate::lifecycle::capture_window(label) && crate::screen::busy(app));
    if !in_use && release_window(app, label, &window, Release::Pressure) {
        note(&format!(
            "La ventana «{label}» perdió su proceso de WebView2 (posible falta de RAM): se liberó y se recreará al usarla."
        ));
        return;
    }
    if crate::lifecycle::claim_reload(label) {
        let _ = window.reload();
        note(&format!("La ventana «{label}» perdió su proceso de WebView2: recargada (audio intacto)."));
    } else {
        note(&format!(
            "La ventana «{label}» volvió a perder su proceso de WebView2 en menos de 30 s: no se recarga en bucle."
        ));
    }
}

// ---- Telemetry ------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MemoryStats {
    pub process_count: u32,
    pub working_set_mb: f64,
    pub private_mb: f64,
    pub rust_mb: f64,
    pub webview_mb: f64,
    pub open_windows: Vec<String>,
    pub system_total_mb: u64,
    pub system_available_mb: u64,
    pub low_memory: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ProcessSample {
    pid: u32,
    working_set: u64,
    private: u64,
}

/// Descendants of `root` (children, grandchildren…) from `(pid, parent)` pairs. A parent id
/// can be recycled by Windows: `created` (creation time) rejects a "child" older than its
/// parent. Cycles and duplicates are ignored.
fn descendants(root: u32, entries: &[(u32, u32)], created: impl Fn(u32) -> Option<u64>) -> Vec<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(pid, parent) in entries {
        if pid != parent && pid != 0 {
            children.entry(parent).or_default().push(pid);
        }
    }
    let mut seen = std::collections::HashSet::from([root]);
    let mut queue = std::collections::VecDeque::from([root]);
    let mut found = Vec::new();
    while let Some(parent) = queue.pop_front() {
        let parent_created = created(parent);
        for &child in children.get(&parent).map(Vec::as_slice).unwrap_or_default() {
            if !seen.insert(child) {
                continue;
            }
            let recycled = matches!((parent_created, created(child)), (Some(p), Some(c)) if c < p);
            if recycled {
                continue;
            }
            found.push(child);
            queue.push_back(child);
        }
    }
    found
}

fn megabytes(bytes: u64) -> f64 {
    (bytes as f64 / 1_048_576.0 * 10.0).round() / 10.0
}

fn summarize(own: ProcessSample, children: &[ProcessSample], windows: Vec<String>, memory: Option<SystemMemory>, low: bool) -> MemoryStats {
    let webview: u64 = children.iter().map(|p| p.private).sum();
    let working_set = own.working_set + children.iter().map(|p| p.working_set).sum::<u64>();
    MemoryStats {
        process_count: 1 + children.len() as u32,
        working_set_mb: megabytes(working_set),
        private_mb: megabytes(own.private + webview),
        rust_mb: megabytes(own.private),
        webview_mb: megabytes(webview),
        open_windows: windows,
        system_total_mb: memory.map(|m| m.total_mb).unwrap_or_default(),
        system_available_mb: memory.map(|m| m.available_mb).unwrap_or_default(),
        low_memory: low,
    }
}

#[cfg(windows)]
mod process {
    use super::ProcessSample;
    use windows::Win32::{
        Foundation::{CloseHandle, FILETIME, HANDLE},
        System::{
            Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS},
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX},
            Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ},
        },
    };
    struct Owned(HANDLE);
    impl Drop for Owned {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    /// Every process on the system as `(pid, parent pid)`, from one Toolhelp snapshot.
    pub fn table() -> Vec<(u32, u32)> {
        let mut rows = Vec::new();
        unsafe {
            let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return rows; };
            let snapshot = Owned(snapshot);
            let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            if Process32FirstW(snapshot.0, &mut entry).is_ok() {
                loop {
                    rows.push((entry.th32ProcessID, entry.th32ParentProcessID));
                    if Process32NextW(snapshot.0, &mut entry).is_err() {
                        break;
                    }
                }
            }
        }
        rows
    }
    fn open(pid: u32) -> Option<Owned> {
        unsafe {
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, false, pid)
                .or_else(|_| OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid))
                .ok()
                .map(Owned)
        }
    }
    pub fn created(pid: u32) -> Option<u64> {
        let process = open(pid)?;
        let (mut creation, mut exit, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        unsafe { GetProcessTimes(process.0, &mut creation, &mut exit, &mut kernel, &mut user) }.ok()?;
        Some((u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
    }
    pub fn sample(pid: u32) -> Option<ProcessSample> {
        let process = open(pid)?;
        let mut counters = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        unsafe {
            GetProcessMemoryInfo(
                process.0,
                (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
                counters.cb,
            )
        }
        .ok()?;
        Some(ProcessSample {
            pid,
            working_set: counters.WorkingSetSize as u64,
            private: counters.PrivateUsage as u64,
        })
    }
}

/// Measures the real process tree (this process plus WebView2's browser, renderer, GPU and
/// utility processes) without spawning PowerShell.
pub fn collect_stats(app: &tauri::AppHandle) -> MemoryStats {
    let mut windows: Vec<String> = app
        .webview_windows()
        .into_keys()
        .filter(|label| !crate::lifecycle::is_retiring(label))
        .collect();
    windows.sort();
    let memory = system_memory();
    let low = is_low_memory();
    #[cfg(windows)]
    {
        let own_pid = std::process::id();
        let tree = descendants(own_pid, &process::table(), process::created);
        let own = process::sample(own_pid).unwrap_or(ProcessSample { pid: own_pid, ..Default::default() });
        let children: Vec<ProcessSample> = tree.into_iter().filter_map(process::sample).collect();
        summarize(own, &children, windows, memory, low)
    }
    #[cfg(not(windows))]
    summarize(ProcessSample::default(), &[], windows, memory, low)
}

#[tauri::command]
pub async fn memory_stats(window: tauri::WebviewWindow, app: tauri::AppHandle) -> Result<MemoryStats, String> {
    crate::settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || collect_stats(&app))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn memory_release_idle(window: tauri::WebviewWindow, app: tauri::AppHandle) -> Result<MemoryStats, String> {
    crate::settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let released = release_idle(&app);
        if released.is_empty() {
            note("Liberar memoria: no había ventanas ni modelos inactivos.");
        } else {
            note(&format!("Liberar memoria: {}", released.join(", ")));
        }
        // Destruction goes through the event loop and WebView2 exits its processes
        // asynchronously: give it a moment so the numbers show the result.
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline
            && released.iter().any(|label| app.get_webview_window(label).is_some())
        {
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(300));
        collect_stats(&app)
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_follows_the_kernel_signal_and_both_thresholds() {
        let pc = |total_mb, available_mb| SystemMemory { total_mb, available_mb };
        // The measured PC: 15.9 GB with 2.6 GB free is healthy.
        assert!(!under_pressure(pc(16_281, 2_662), false));
        assert!(under_pressure(pc(16_281, 2_662), true));
        assert!(under_pressure(pc(16_281, 2_047), false), "under 2 GB free");
        assert!(under_pressure(pc(32_768, 3_800), false), "under 12 % of 32 GB");
        assert!(!under_pressure(pc(32_768, 4_000), false));
        assert!(!under_pressure(SystemMemory::default(), false), "unknown memory is not pressure");
    }

    #[test]
    fn sweep_only_targets_parked_windows_past_their_timer() {
        assert!(!sweep_due("main", Duration::from_secs(5)));
        assert!(sweep_due("main", HIDDEN_WINDOW_RELEASE));
        assert!(sweep_due("details", HIDDEN_WINDOW_RELEASE));
        // These have their own generation-cancelled timers (library.rs, screen.rs, tray.rs, main.rs).
        for label in ["recorder", "library", "screen-ink", "screen-tools", "tray-menu"] {
            assert!(!sweep_due(label, Duration::from_secs(3600)), "{label}");
        }
    }

    #[test]
    fn process_tree_follows_children_and_rejects_recycled_parents() {
        // 100 = Whispera, 200 = msedgewebview2 browser, 300/301 = renderer/GPU,
        // 400 claims 100 as parent but is older (pid 100 was recycled), 500 is unrelated.
        let entries = [(100, 4), (200, 100), (300, 200), (301, 200), (400, 100), (500, 4), (100, 100)];
        let created = |pid: u32| Some(match pid { 100 => 50, 400 => 10, _ => 60 + u64::from(pid) });
        let mut tree = descendants(100, &entries, created);
        tree.sort();
        assert_eq!(tree, vec![200, 300, 301]);
        // Cycles terminate.
        assert_eq!(descendants(1, &[(2, 1), (1, 2)], |_| None), vec![2]);
    }

    #[test]
    fn stats_split_rust_and_webview_memory_in_camel_case() {
        let own = ProcessSample { pid: 1, working_set: 60 * 1_048_576, private: 70 * 1_048_576 };
        let children = [
            ProcessSample { pid: 2, working_set: 40 * 1_048_576, private: 44 * 1_048_576 },
            ProcessSample { pid: 3, working_set: 10 * 1_048_576, private: 152 * 1_048_576 + 314_573 },
        ];
        let stats = summarize(own, &children, vec!["recorder".into()], Some(SystemMemory { total_mb: 16_281, available_mb: 2_662 }), false);
        assert_eq!(stats.process_count, 3);
        assert_eq!(stats.rust_mb, 70.0);
        assert_eq!(stats.webview_mb, 196.3);
        assert_eq!(stats.private_mb, 266.3);
        assert_eq!(stats.working_set_mb, 110.0);
        let json = serde_json::to_value(&stats).unwrap();
        for key in ["processCount", "workingSetMb", "privateMb", "rustMb", "webviewMb", "openWindows", "systemTotalMb", "systemAvailableMb", "lowMemory"] {
            assert!(json.get(key).is_some(), "{key}");
        }
        // Deep idle: no WebView left, a single Rust process.
        let idle = summarize(own, &[], vec![], None, false);
        assert_eq!((idle.process_count, idle.webview_mb, idle.rust_mb), (1, 0.0, 70.0));
    }

    #[test]
    fn light_mode_is_mirrored_and_makes_the_app_lean() {
        set_low_memory_mode(true);
        assert!(low_memory_mode());
        assert!(lean());
        set_low_memory_mode(false);
        assert!(!low_memory_mode());
    }

    #[cfg(windows)]
    #[test]
    fn only_an_exited_renderer_triggers_recovery() {
        use webview2_com::Microsoft::Web::WebView2::Win32::*;
        assert!(is_render_exit(COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED.0));
        for kind in [
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
            COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED,
        ] {
            assert!(!is_render_exit(kind.0));
        }
        let acted: Vec<i32> = (-1..=12).filter(|kind| is_render_exit(*kind)).collect();
        assert_eq!(acted, vec![COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED.0]);
    }

    #[cfg(windows)]
    #[test]
    fn live_process_tree_includes_this_process() {
        let memory = system_memory().expect("GlobalMemoryStatusEx");
        assert!(memory.total_mb > 0 && memory.available_mb <= memory.total_mb);
        let own = process::sample(std::process::id()).expect("own process sample");
        assert!(own.private > 0 && own.working_set > 0);
        assert!(process::table().iter().any(|(pid, _)| *pid == std::process::id()));
    }
}
