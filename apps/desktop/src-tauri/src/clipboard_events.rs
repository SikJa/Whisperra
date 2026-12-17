//! Wake the existing collector on clipboard changes, including Cut. No key hook.
//!
//! The listener is a message-only window (`HWND_MESSAGE`: no WebView2, no paint, a few KB)
//! owned by a dedicated thread with its own `GetMessageW` loop. It does not depend on any
//! Tauri window, so Settings (`main`) and every other WebView can be destroyed while idle
//! without silencing `WM_CLIPBOARDUPDATE`.
#[cfg(windows)]
use std::sync::{
    atomic::{AtomicIsize, Ordering},
    mpsc::{sync_channel, Receiver, SyncSender, TrySendError},
    Mutex, Once,
};

#[cfg(windows)]
static SUBSCRIBERS: Mutex<Vec<SyncSender<()>>> = Mutex::new(Vec::new());
#[cfg(windows)]
static START: Once = Once::new();
/// HWND of the message-only listener, `0` until it is listening.
#[cfg(windows)]
static LISTENER: AtomicIsize = AtomicIsize::new(0);

/// Wakes every live subscriber. A full channel already has a wake pending; a closed one
/// belongs to a collector that is gone and is dropped from the list.
#[cfg(windows)]
fn broadcast(subscribers: &mut Vec<SyncSender<()>>) {
    subscribers.retain(|sender| !matches!(sender.try_send(()), Err(TrySendError::Disconnected(_))));
}

#[cfg(windows)]
fn notify() {
    if let Ok(mut subscribers) = SUBSCRIBERS.lock() {
        broadcast(&mut subscribers);
    }
}

#[cfg(windows)]
unsafe extern "system" fn listener_proc(
    hwnd: windows::Win32::Foundation::HWND,
    message: u32,
    wp: windows::Win32::Foundation::WPARAM,
    lp: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{DefWindowProcW, WM_CLIPBOARDUPDATE};
    if message == WM_CLIPBOARDUPDATE {
        notify();
        return windows::Win32::Foundation::LRESULT(0);
    }
    DefWindowProcW(hwnd, message, wp, lp)
}

#[cfg(windows)]
fn listen() -> Result<(), String> {
    use windows::{
        core::w,
        Win32::{
            Foundation::HINSTANCE,
            System::{DataExchange::AddClipboardFormatListener, LibraryLoader::GetModuleHandleW},
            UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, RegisterClassW,
                HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WNDCLASSW,
            },
        },
    };
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None).map_err(|e| e.to_string())?.into();
        let class = w!("WhisperaClipboardListener");
        let description = WNDCLASSW {
            lpfnWndProc: Some(listener_proc),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassW(&description) == 0 {
            return Err(format!("RegisterClassW: {}", windows::core::Error::from_win32()));
        }
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("Whispera clipboard listener"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            None,
        )
        .map_err(|e| format!("CreateWindowExW: {e}"))?;
        if let Err(error) = AddClipboardFormatListener(hwnd) {
            let _ = DestroyWindow(hwnd);
            return Err(format!("AddClipboardFormatListener: {error}"));
        }
        LISTENER.store(hwnd.0 as isize, Ordering::SeqCst);
        let mut message = MSG::default();
        // GetMessageW returns -1 on failure: only a positive value carries a message.
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            DispatchMessageW(&message);
        }
        LISTENER.store(0, Ordering::SeqCst);
    }
    Ok(())
}

#[cfg(windows)]
fn ensure_listener() {
    START.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("whispera-clipboard-listener".into())
            .stack_size(64 * 1024)
            .spawn(|| {
                if let Err(error) = listen() {
                    crate::lifecycle::record(&format!("Clipboard listener unavailable: {error}"));
                }
            });
        if let Err(error) = spawned {
            crate::lifecycle::record(&format!("Clipboard listener thread failed: {error}"));
        }
    });
}

/// Subscribes to clipboard changes through the native message-only listener. Each call
/// gets its own channel; the listener thread starts on the first call.
#[cfg(windows)]
pub fn subscribe_native() -> Receiver<()> {
    let (send, receive) = sync_channel(1);
    if let Ok(mut subscribers) = SUBSCRIBERS.lock() {
        subscribers.push(send);
    }
    ensure_listener();
    receive
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn closed_subscribers_are_dropped_and_full_ones_keep_their_pending_wake() {
        let (alive, alive_rx) = sync_channel(1);
        let (gone, gone_rx) = sync_channel::<()>(1);
        drop(gone_rx);
        let mut list = vec![alive, gone];
        broadcast(&mut list);
        assert_eq!(list.len(), 1);
        // A second change before the collector woke up does not queue twice or block.
        broadcast(&mut list);
        assert_eq!(list.len(), 1);
        assert!(alive_rx.try_recv().is_ok());
        assert!(alive_rx.try_recv().is_err());
    }

    #[test]
    fn message_only_listener_wakes_every_subscriber_without_any_webview() {
        use windows::Win32::{
            Foundation::{HWND, LPARAM, WPARAM},
            UI::WindowsAndMessaging::{PostMessageW, WM_CLIPBOARDUPDATE},
        };
        let first = subscribe_native();
        let second = subscribe_native();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while LISTENER.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let hwnd = LISTENER.load(Ordering::SeqCst);
        assert_ne!(hwnd, 0, "the message-only listener did not start");
        // Simulated notification: the test never touches the user's real clipboard.
        unsafe {
            PostMessageW(Some(HWND(hwnd as _)), WM_CLIPBOARDUPDATE, WPARAM(0), LPARAM(0)).unwrap();
        }
        assert!(first.recv_timeout(Duration::from_secs(5)).is_ok());
        assert!(second.recv_timeout(Duration::from_secs(5)).is_ok());
    }
}
