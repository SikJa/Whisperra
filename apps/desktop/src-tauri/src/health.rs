use crate::{
    engine::Engine,
    storage::{Settings, Store},
};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Condvar, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{Manager, State};
pub struct Health {
    beats: Mutex<HashMap<String, Instant>>,
    restarts: Mutex<Vec<Instant>>,
    enabled: AtomicBool,
    wake_lock: Mutex<bool>,
    wake_cv: Condvar,
}
fn wake_health(health: &Health) {
    let mut pending = health.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
    *pending = true;
    health.wake_cv.notify_all();
}
pub fn set_watchdog(app: &tauri::AppHandle, enabled: bool) {
    if let Some(health) = app.try_state::<Health>() {
        let previous = health.enabled.swap(enabled, Ordering::SeqCst);
        if enabled && !previous {
            wake_health(&health);
        }
    }
}
pub fn notify_visible(app: &tauri::AppHandle) {
    if let Some(health) = app.try_state::<Health>() {
        if health.enabled.load(Ordering::Relaxed) {
            wake_health(&health);
        }
    }
}
#[tauri::command]
pub fn ui_heartbeat(window: tauri::WebviewWindow, health: State<Health>) {
    if let Ok(mut beats) = health.beats.lock() {
        beats.insert(window.label().into(), Instant::now());
    }
    if health.enabled.load(Ordering::Relaxed) {
        wake_health(&health);
    }
}
pub fn busy(phase: &str) -> bool {
    ["recording", "paused", "processing"].contains(&phase)
}
fn stale_heartbeat(beat: Option<&mut Instant>, reset: bool) -> bool {
    let Some(beat) = beat else { return false; };
    if reset { *beat = Instant::now(); }
    beat.elapsed() > Duration::from_secs(30)
}
fn monitored_window(visible: bool, minimized: bool) -> bool {
    // Windows keeps WS_VISIBLE set while minimized; its WebView may suspend
    // document heartbeats. Treat restore like show, with a fresh grace period.
    visible && !minimized
}
#[cfg(test)]
mod tests {
    #[test]
    fn minimized_windows_get_a_fresh_watchdog_grace_on_restore() {
        assert!(!super::monitored_window(false, false));
        assert!(!super::monitored_window(true, true));
        assert!(super::monitored_window(true, false));
        let mut old = std::time::Instant::now() - std::time::Duration::from_secs(60);
        assert!(!super::stale_heartbeat(Some(&mut old), true));
        assert!(!super::stale_heartbeat(Some(&mut old), false));
    }
    #[test]
    fn never_reload_during_audio_work() {
        for phase in ["recording", "paused", "processing"] {
            assert!(super::busy(phase));
        }
        assert!(!super::busy("idle"));
    }
    #[test]
    fn watchdog_requires_opt_in_and_resets_on_show_or_recording() {
        assert!(!super::stale_heartbeat(None, false));
        let mut old = std::time::Instant::now() - std::time::Duration::from_secs(60);
        assert!(super::stale_heartbeat(Some(&mut old), false));
        assert!(!super::stale_heartbeat(Some(&mut old), true));
        assert!(!super::stale_heartbeat(Some(&mut old), false));
    }
}
#[tauri::command]
pub fn restart_app(app: tauri::AppHandle) -> Result<(), String> {
    if crate::screen::busy(&app) {
        return Err("Termina la grabacion de pantalla antes de reiniciar".into());
    }
    if busy(&app.state::<Engine>().recorder.snapshot().phase)
        || app
            .state::<Engine>()
            .processing
            .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err("Termina o guarda la grabacion antes de reiniciar".into());
    }
    crate::engine::shutdown(&app);
    crate::lifecycle::record("Manual restart requested");
    #[cfg(target_os = "macos")]
    {
        tauri_plugin_single_instance::destroy(&app);
        crate::lifecycle::clean_exit();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(bundle) = exe
                .ancestors()
                .find(|p| p.extension().and_then(|e| e.to_str()) == Some("app"))
            {
                let _ = std::process::Command::new("/usr/bin/open")
                    .args(["-n"])
                    .arg(bundle)
                    .args(["--args", "--settings"])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
                std::process::exit(0);
            }
        }
        app.restart();
    }
    #[cfg(not(target_os = "macos"))]
    {
        app.restart();
    }
}
pub fn start(app: &tauri::AppHandle) {
    let initial_enabled = app
        .state::<Store>()
        .get::<Settings>("settings")
        .map(|s| s.watchdog)
        .unwrap_or(true);
    app.manage(Health {
        beats: Mutex::new(HashMap::new()),
        restarts: Mutex::new(vec![]),
        enabled: AtomicBool::new(initial_enabled),
        wake_lock: Mutex::new(false),
        wake_cv: Condvar::new(),
    });
    let app = app.clone();
    std::thread::spawn(move || {
        let mut visible = std::collections::HashSet::new();
        loop {
            let health = app.state::<Health>();
            // Clear wakeup flag before inspecting state so concurrent show/heartbeat signals are never missed.
            if let Ok(mut pending) = health.wake_lock.lock() {
                *pending = false;
            }
            let enabled = health.enabled.load(Ordering::SeqCst);
            // Sleep on the condvar whenever the watchdog is disabled: zero idle wakeups or SQLite reads.
            if !enabled {
                visible.clear();
                let pending = health.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
                let mut pending = health
                    .wake_cv
                    .wait_while(pending, |woken| !*woken)
                    .unwrap_or_else(|e| e.into_inner());
                *pending = false;
                continue;
            }
            let occupied = busy(&app.state::<Engine>().recorder.snapshot().phase)
                || crate::screen::busy(&app)
                || app
                    .state::<Engine>()
                    .processing
                    .load(Ordering::SeqCst);
            let windows = app.webview_windows();
            visible.retain(|label| windows.contains_key(label));
            if let Ok(mut beats) = health.beats.lock() { beats.retain(|label, _| windows.contains_key(label)); }
            for (label, window) in windows {
                // A window being destroyed for idleness is not hung: never reload it.
                if crate::lifecycle::is_retiring(&label) {
                    visible.remove(&label);
                    continue;
                }
                // A floating window left WS_VISIBLE with a 0x0 region is hidden for the user:
                // hide it for real so it stops rendering and does not keep this loop awake.
                crate::floating_window::heal_collapsed(&window);
                if !monitored_window(crate::floating_window::on_screen(&window), window.is_minimized().unwrap_or(false)) {
                    visible.remove(&label);
                    continue;
                }
                let first = visible.insert(label.clone());
                let stale = {
                    let mut beats = match health.beats.lock() {
                        Ok(b) => b,
                        Err(_) => continue,
                    };
                    // Auxiliary editors do not implement heartbeats; silence is not a hang.
                    stale_heartbeat(beats.get_mut(&label), first || occupied || !enabled)
                };
                if stale {
                    let mut attempts = match health.restarts.lock() {
                        Ok(a) => a,
                        Err(_) => continue,
                    };
                    attempts.retain(|a| a.elapsed() < Duration::from_secs(600));
                    if attempts.len() >= 2 {
                        continue;
                    }
                    attempts.push(Instant::now());
                    // Reload only the unresponsive renderer, never stop the audio engine.
                    let _ = app
                        .state::<Store>()
                        .event("UI sin respuesta: recargando ventana (audio intacto)");
                    if let Ok(url) = window.url() {
                        let _ = window.navigate(url);
                    }
                    if let Ok(mut b) = health.beats.lock() {
                        b.insert(label, Instant::now());
                    }
                }
            }
            if visible.is_empty() {
                let pending = health.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
                let mut pending = health
                    .wake_cv
                    .wait_while(pending, |woken| !*woken)
                    .unwrap_or_else(|e| e.into_inner());
                *pending = false;
            } else {
                std::thread::sleep(Duration::from_secs(3));
            }
        }
    });
}
