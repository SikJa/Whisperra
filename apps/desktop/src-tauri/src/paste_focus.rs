//! Remember the last editable control per external window. COM objects stay on
//! one MTA thread; only numeric tokens cross into the dictation worker.
#[cfg(target_os = "macos")]
#[path = "macos/paste_focus.rs"]
mod platform;
#[cfg(target_os = "macos")]
pub use platform::*;

#[cfg(target_os = "windows")]
mod platform {
    use std::{
        collections::{HashMap, VecDeque},
        sync::{mpsc, OnceLock},
        time::{Duration, Instant},
    };
    use windows::Win32::{
        Foundation::HWND,
        System::Com::{
            CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
        },
        UI::{
            Accessibility::{
                CUIAutomation, IUIAutomation, IUIAutomationElement,
                IUIAutomationSelectionItemPattern, IUIAutomationTextPattern,
                IUIAutomationValuePattern,
                UIA_DocumentControlTypeId as UIA_DOCUMENT_CONTROL_TYPE_ID,
                UIA_EditControlTypeId as UIA_EDIT_CONTROL_TYPE_ID, UIA_SelectionItemPatternId,
                UIA_TabItemControlTypeId, UIA_TextPatternId, UIA_ValuePatternId,
            },
            WindowsAndMessaging::{
                GetAncestor, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo,
                GetWindowThreadProcessId, IsChild, IsWindow, GA_ROOTOWNER, GUITHREADINFO,
            },
        },
    };

    #[derive(Clone, Copy)]
    pub struct Tracked {
        pub focus: isize,
        pub token: u64,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FieldMatch { Same, Different, Unknown }

    /// The browser tab that was in front when a dictation started.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TabMatch {
        /// Still the selected tab of its window.
        Same,
        /// Another tab is selected (a switch back was requested when asked to).
        Different,
        /// The tab closed or no longer answers: the destination is ambiguous.
        Unavailable,
        /// No tab was identified at capture (not a browser, or no tab strip found).
        Untracked,
    }

    #[derive(Clone, Copy, Default)]
    pub struct CaptureFlags {
        /// Identify the selected tab and the page host (browsers only).
        pub browser: bool,
        /// Keep a one-way fingerprint of the selected text ("edit the selection").
        pub selection: bool,
    }

    pub struct Captured {
        pub field: Option<Tracked>,
        pub tab: Option<u64>,
    }

    enum Request {
        Capture(isize, u32, CaptureFlags, mpsc::Sender<Captured>),
        Focus(u64, bool, Instant, mpsc::Sender<FieldMatch>),
        Tab(u64, bool, mpsc::Sender<TabMatch>),
        Site(u64, mpsc::Sender<Option<String>>),
        Occurrences(u64, String, mpsc::Sender<Option<usize>>),
        Selection(u64, mpsc::Sender<Option<bool>>),
    }
    struct Field {
        hwnd: isize,
        pid: u32,
        focus: isize,
        element: IUIAutomationElement,
    }
    struct Tab {
        hwnd: isize,
        element: IUIAutomationElement,
    }
    static TRACKER: OnceLock<mpsc::SyncSender<Request>> = OnceLock::new();

    pub fn start() {
        TRACKER.get_or_init(|| {
            let (sender, receiver) = mpsc::sync_channel(8);
            let _ = std::thread::Builder::new()
                .name("whispera-input-focus".into())
                .spawn(move || unsafe {
                    if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                        return;
                    }
                    let Ok(automation): Result<IUIAutomation, _> =
                        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                    else {
                        return;
                    };
                    let mut recent = HashMap::<isize, Field>::new();
                    let mut order = VecDeque::new();
                    let mut pending = HashMap::<u64, Field>::new();
                    let mut tabs = HashMap::<u64, Tab>::new();
                    let mut sites = HashMap::<u64, String>::new();
                    let mut fingerprints = HashMap::<u64, [u8; 32]>::new();
                    let mut tokens = VecDeque::new();
                    let mut next_token = 0u64;
                    let mut last_seen: Option<(isize, isize)> = None;
                    let mut idle_ticks = 0u32;
                    loop {
                        let poll = if idle_ticks >= 4 {
                            Duration::from_millis(1000)
                        } else {
                            Duration::from_millis(250)
                        };
                        let request = match receiver.recv_timeout(poll) {
                            Ok(request) => Some(request),
                            Err(mpsc::RecvTimeoutError::Timeout) => None,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        };
                        if request.is_some() {
                            idle_ticks = 0;
                        }
                        // Focus checks must not wait behind another scan of the foreground field.
                        if matches!(&request, None | Some(Request::Capture(..))) {
                            let force = if let Some(Request::Capture(hwnd, ..)) = &request {
                                // A capture must only return the result of the current UIA query.
                                recent.remove(hwnd);
                                order.retain(|old| old != hwnd);
                                true
                            } else {
                                false
                            };
                            if remember(&automation, &mut recent, &mut order, &mut last_seen, force)
                            {
                                idle_ticks = 0;
                            } else {
                                idle_ticks = idle_ticks.saturating_add(1);
                            }
                        }
                        match request {
                            Some(Request::Capture(hwnd, pid, flags, reply)) => {
                                let front = GetForegroundWindow() == HWND(hwnd as _);
                                let tracked = recent
                                    .get(&hwnd)
                                    .filter(|field| field.pid == pid && GetForegroundWindow() == HWND(hwnd as _))
                                    .map(|field| {
                                        next_token = next_token.wrapping_add(1);
                                        pending.insert(
                                            next_token,
                                            Field {
                                                hwnd,
                                                pid,
                                                focus: field.focus,
                                                element: field.element.clone(),
                                            },
                                        );
                                        tokens.push_back(next_token);
                                        Tracked {
                                            focus: field.focus,
                                            token: next_token,
                                        }
                                    });
                                // Reply first: tab and page identification walk the browser UI
                                // and must never delay the capture (and so the paste) itself.
                                // Later requests for these tokens queue behind this work.
                                let tab_token = (flags.browser && front).then(|| {
                                    next_token = next_token.wrapping_add(1);
                                    tokens.push_back(next_token);
                                    next_token
                                });
                                while tokens.len() > 32 {
                                    if let Some(old) = tokens.pop_front() {
                                        pending.remove(&old);
                                        tabs.remove(&old);
                                        sites.remove(&old);
                                        fingerprints.remove(&old);
                                    }
                                }
                                let _ = reply.send(Captured { field: tracked, tab: tab_token });
                                if let Some(token) = tab_token {
                                    if let Some(element) = selected_tab(&automation, HWND(hwnd as _)) {
                                        tabs.insert(token, Tab { hwnd, element });
                                    }
                                }
                                if let Some(field) = tracked.and_then(|t| pending.get(&t.token).map(|f| (t.token, f))) {
                                    let (token, field) = field;
                                    if flags.browser {
                                        if let Some(host) = page_host(&automation, &field.element) {
                                            sites.insert(token, host);
                                        }
                                    }
                                    if flags.selection {
                                        if let Some(digest) = selection_digest(&field.element) {
                                            fingerprints.insert(token, digest);
                                        }
                                    }
                                }
                            }
                            Some(Request::Tab(token, select, reply)) => {
                                let result = tabs.get(&token).map_or(TabMatch::Untracked, |tab| {
                                    if !IsWindow(Some(HWND(tab.hwnd as _))).as_bool() {
                                        return TabMatch::Unavailable;
                                    }
                                    let Ok(pattern) = tab.element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) else {
                                        return TabMatch::Unavailable;
                                    };
                                    match pattern.CurrentIsSelected() {
                                        Ok(selected) if selected.as_bool() => TabMatch::Same,
                                        Ok(_) => {
                                            if select {
                                                // Documented UIA pattern: browsers switch to the tab.
                                                let _ = pattern.Select();
                                            }
                                            TabMatch::Different
                                        }
                                        Err(_) => TabMatch::Unavailable,
                                    }
                                });
                                let _ = reply.send(result);
                            }
                            Some(Request::Site(token, reply)) => {
                                let _ = reply.send(sites.get(&token).cloned());
                            }
                            Some(Request::Occurrences(token, needle, reply)) => {
                                let count = pending
                                    .get(&token)
                                    .and_then(|field| field_text(&field.element))
                                    .and_then(|text| super::occurrences(&text, &needle));
                                let _ = reply.send(count);
                            }
                            Some(Request::Selection(token, reply)) => {
                                let result = fingerprints.get(&token).map(|expected| {
                                    pending
                                        .get(&token)
                                        .and_then(|field| selection_digest(&field.element))
                                        .is_some_and(|now| &now == expected)
                                });
                                let _ = reply.send(result);
                            }
                            Some(Request::Focus(token, restore, deadline, reply)) => {
                                let ready = pending.get(&token).map_or(FieldMatch::Unknown, |field| {
                                    let hwnd = HWND(field.hwnd as _);
                                    let mut pid = 0;
                                    GetWindowThreadProcessId(hwnd, Some(&mut pid));
                                    let mut focus_pid = 0;
                                    GetWindowThreadProcessId(
                                        HWND(field.focus as _),
                                        Some(&mut focus_pid),
                                    );
                                    if pid != field.pid
                                        || !IsWindow(Some(hwnd)).as_bool()
                                        || GetForegroundWindow() != hwnd
                                        || (restore
                                            && !belongs_to_window_with_focus_pid(
                                                &automation,
                                                &field.element,
                                                hwnd,
                                                focus_pid,
                                            ))
                                    {
                                        return FieldMatch::Unknown;
                                    }
                                    if restore {
                                        if Instant::now() >= deadline
                                            || GetForegroundWindow() != hwnd
                                            || field.element.SetFocus().is_err()
                                        {
                                        return FieldMatch::Unknown;
                                        }
                                    }
                                    field_match(&automation, &field.element)
                                });
                                let _ = reply.send(ready);
                            }
                            None => {}
                        }
                    }
                });
            sender
        });
    }

    unsafe fn field_match(automation: &IUIAutomation, original: &IUIAutomationElement) -> FieldMatch {
        let Ok(current) = automation.GetFocusedElement() else { return FieldMatch::Unknown; };
        if automation.CompareElements(&current, original).is_ok_and(|same| same.as_bool()) {
            return FieldMatch::Same;
        }
        // A provider can recreate the same control. Treat incompatible live identities or
        // two distinct on-screen controls as evidence, not an object comparison by itself.
        let (old_id, new_id) = (original.CurrentAutomationId(), current.CurrentAutomationId());
        if let (Ok(old), Ok(new)) = (old_id, new_id) {
            if !old.is_empty() && !new.is_empty() && old != new { return FieldMatch::Different; }
        }
        if let (Ok(old), Ok(new)) = (original.CurrentNativeWindowHandle(), current.CurrentNativeWindowHandle()) {
            if !old.0.is_null() && !new.0.is_null() && old != new { return FieldMatch::Different; }
        }
        if let (Ok(old), Ok(new)) = (original.CurrentBoundingRectangle(), current.CurrentBoundingRectangle()) {
            let disjoint = old.right <= new.left || new.right <= old.left || old.bottom <= new.top || new.bottom <= old.top;
            if old.right > old.left && old.bottom > old.top && new.right > new.left && new.bottom > new.top
                && disjoint && original.CurrentIsOffscreen().is_ok_and(|offscreen| !offscreen.as_bool())
            { return FieldMatch::Different; }
        }
        FieldMatch::Unknown
    }

    unsafe fn hwnd_belongs_to(hwnd: HWND, focus: HWND, hwnd_pid: u32) -> bool {
        if !IsWindow(Some(focus)).as_bool() {
            return false;
        }
        if focus == hwnd || IsChild(hwnd, focus).as_bool() {
            return true;
        }
        let mut focus_pid = 0;
        GetWindowThreadProcessId(focus, Some(&mut focus_pid));
        hwnd_pid != 0 && focus_pid == hwnd_pid && GetAncestor(focus, GA_ROOTOWNER) == hwnd
    }

    unsafe fn is_application_frame_window(hwnd: HWND) -> bool {
        let mut buf = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut buf);
        len > 0
            && buf[..len as usize]
                .iter()
                .copied()
                .eq("ApplicationFrameWindow".encode_utf16())
    }

    unsafe fn remember(
        automation: &IUIAutomation,
        recent: &mut HashMap<isize, Field>,
        order: &mut VecDeque<isize>,
        last_seen: &mut Option<(isize, isize)>,
        force: bool,
    ) -> bool {
        let hwnd = GetForegroundWindow();
        let mut pid = 0;
        let thread = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if thread == 0 || pid == std::process::id() {
            let own = (hwnd.0 as isize, 0);
            if *last_seen != Some(own) {
                *last_seen = Some(own);
            }
            return false;
        }
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(thread, &mut info).is_err() || GetForegroundWindow() != hwnd {
            return false;
        }
        // UWP / WinUI3 / Store frames can host input in another thread or XAML island
        // and report hwndFocus == NULL; fall back to the top-level window handle.
        if info.hwndFocus.0.is_null() {
            info.hwndFocus = hwnd;
        }
        if !hwnd_belongs_to(hwnd, info.hwndFocus, pid) {
            return false;
        }
        // Skip cross-process UIA calls on idle ticks while the foreground window
        // and its focused HWND have not changed; Capture still forces a fresh read
        // for apps like browsers where multiple inputs share one HWND.
        let key = hwnd.0 as isize;
        let current = (key, info.hwndFocus.0 as isize);
        if !force && *last_seen == Some(current) {
            return false;
        }
        *last_seen = Some(current);
        let Ok(element) = automation.GetFocusedElement() else {
            if GetForegroundWindow() == hwnd {
                recent.remove(&key);
                order.retain(|&old| old != key);
            }
            return true;
        };
        let mut focus_pid = 0;
        GetWindowThreadProcessId(info.hwndFocus, Some(&mut focus_pid));
        // Do not remember generic document/body controls or buttons as text fields.
        // Also clear any previous field remembered for this window so a stale URL
        // bar or tab input is never reused after focus moves elsewhere.
        let editable = match element.CurrentControlType().ok() {
            Some(UIA_EDIT_CONTROL_TYPE_ID) => element
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .and_then(|pattern| pattern.CurrentIsReadOnly())
                .map_or(true, |read_only| !read_only.as_bool()),
            Some(UIA_DOCUMENT_CONTROL_TYPE_ID) => element
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .and_then(|pattern| pattern.CurrentIsReadOnly())
                .is_ok_and(|read_only| !read_only.as_bool()),
            _ => false,
        };
        if !editable
            || !element
                .CurrentIsEnabled()
                .map(|v| v.as_bool())
                .unwrap_or(false)
            || !element
                .CurrentIsKeyboardFocusable()
                .map(|v| v.as_bool())
                .unwrap_or(false)
            || !belongs_to_window_with_focus_pid(automation, &element, hwnd, focus_pid)
        {
            if GetForegroundWindow() == hwnd {
                recent.remove(&key);
                order.retain(|&old| old != key);
            }
            return true;
        }
        if GetForegroundWindow() != hwnd {
            return true;
        }
        recent.insert(
            key,
            Field {
                hwnd: key,
                pid,
                focus: info.hwndFocus.0 as isize,
                element,
            },
        );
        order.retain(|&old| old != key);
        order.push_back(key);
        while order.len() > 16 {
            if let Some(old) = order.pop_front() {
                recent.remove(&old);
            }
        }
        true
    }

    /// The selected tab item of a browser window, from its own UI only: page
    /// documents are never entered. Two selected tabs (split views) are ambiguous.
    unsafe fn selected_tab(automation: &IUIAutomation, hwnd: HWND) -> Option<IUIAutomationElement> {
        let root = automation.ElementFromHandle(hwnd).ok()?;
        let walker = automation.ControlViewWalker().ok()?;
        let mut queue = VecDeque::from([(root, 0u32)]);
        let mut visited = 0u32;
        let mut found: Option<IUIAutomationElement> = None;
        while let Some((node, depth)) = queue.pop_front() {
            visited += 1;
            if visited > 800 || GetForegroundWindow() != hwnd {
                break;
            }
            let kind = node.CurrentControlType().ok();
            if kind == Some(UIA_TabItemControlTypeId) {
                let selected = node
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .and_then(|pattern| pattern.CurrentIsSelected())
                    .is_ok_and(|selected| selected.as_bool());
                if selected {
                    if found.is_some() {
                        return None;
                    }
                    found = Some(node);
                }
                continue;
            }
            if kind == Some(UIA_DOCUMENT_CONTROL_TYPE_ID) || depth >= 16 {
                continue;
            }
            let mut child = walker.GetFirstChildElement(&node).ok();
            while let Some(element) = child {
                child = walker.GetNextSiblingElement(&element).ok();
                queue.push_back((element, depth + 1));
            }
        }
        found
    }

    /// Host of the outermost page around a field, from the document's URL value.
    unsafe fn page_host(automation: &IUIAutomation, element: &IUIAutomationElement) -> Option<String> {
        let walker = automation.ControlViewWalker().ok()?;
        let mut node = element.clone();
        let mut url = None;
        for _ in 0..128 {
            if node.CurrentControlType().ok() == Some(UIA_DOCUMENT_CONTROL_TYPE_ID) {
                if let Ok(value) = node
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|pattern| pattern.CurrentValue())
                {
                    url = Some(value.to_string());
                }
            }
            let Ok(parent) = walker.GetParentElement(&node) else { break };
            node = parent;
        }
        crate::app_identity::url_host(&url?)
    }

    unsafe fn is_password(element: &IUIAutomationElement) -> bool {
        // Unknown counts as protected.
        element.CurrentIsPassword().map_or(true, |protected| protected.as_bool())
    }

    /// Text of an editable field, read only to count the dictation in it.
    unsafe fn field_text(element: &IUIAutomationElement) -> Option<String> {
        if is_password(element) {
            return None;
        }
        let value = element
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .and_then(|pattern| pattern.CurrentValue())
            .ok()
            .map(|value| value.to_string());
        if value.as_deref().is_some_and(|value| !value.is_empty()) {
            return value;
        }
        element
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .and_then(|pattern| pattern.DocumentRange())
            .and_then(|range| range.GetText(2_000_000))
            .ok()
            .map(|text| text.to_string())
            .or(value)
    }

    /// One-way fingerprint of the selected text; the text itself is dropped at once.
    unsafe fn selection_digest(element: &IUIAutomationElement) -> Option<[u8; 32]> {
        use sha2::{Digest, Sha256};
        if is_password(element) {
            return None;
        }
        let pattern = element
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .ok()?;
        let ranges = pattern.GetSelection().ok()?;
        let count = ranges.Length().ok()?;
        let mut hasher = Sha256::new();
        let mut selected = false;
        for index in 0..count {
            let text = ranges.GetElement(index).ok()?.GetText(2_000_000).ok()?.to_string();
            selected |= !text.is_empty();
            hasher.update(text.as_bytes());
            hasher.update([0u8]);
        }
        selected.then(|| hasher.finalize().into())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    unsafe fn belongs_to_window(
        automation: &IUIAutomation,
        element: &IUIAutomationElement,
        hwnd: HWND,
    ) -> bool {
        belongs_to_window_with_focus_pid(automation, element, hwnd, 0)
    }

    unsafe fn belongs_to_window_with_focus_pid(
        automation: &IUIAutomation,
        element: &IUIAutomationElement,
        hwnd: HWND,
        focus_pid: u32,
    ) -> bool {
        let mut hwnd_pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut hwnd_pid));
        let allow_cross_pid = is_application_frame_window(hwnd);
        let Ok(walker) = automation.ControlViewWalker() else {
            return false;
        };
        let mut node = element.clone();
        for _ in 0..128 {
            if let Ok(native) = node.CurrentNativeWindowHandle() {
                if !native.0.is_null() {
                    return hwnd_belongs_to(hwnd, native, hwnd_pid);
                }
            }
            if !allow_cross_pid && hwnd_pid != 0 {
                if let Ok(node_pid) = node.CurrentProcessId() {
                    let npid = node_pid as u32;
                    if npid != 0 && npid != hwnd_pid && (focus_pid == 0 || npid != focus_pid) {
                        return false;
                    }
                }
            }
            let Ok(parent) = walker.GetParentElement(&node) else {
                return false;
            };
            node = parent;
        }
        false
    }

    #[allow(dead_code)]
    pub fn capture(hwnd: isize, pid: u32) -> Option<Tracked> {
        capture_context(hwnd, pid, CaptureFlags::default()).field
    }
    pub fn capture_context(hwnd: isize, pid: u32, flags: CaptureFlags) -> Captured {
        start();
        let empty = || Captured { field: None, tab: None };
        let (reply, response) = mpsc::channel();
        let Some(tracker) = TRACKER.get() else { return empty() };
        if tracker.try_send(Request::Capture(hwnd, pid, flags, reply)).is_err() {
            return empty();
        }
        response
            .recv_timeout(Duration::from_millis(400))
            .unwrap_or_else(|_| empty())
    }
    fn ask<T>(request: impl FnOnce(mpsc::Sender<T>) -> Request, wait: Duration) -> Option<T> {
        let (reply, response) = mpsc::channel();
        TRACKER.get()?.try_send(request(reply)).ok()?;
        response.recv_timeout(wait).ok()
    }
    /// Is the original tab still in front? With `select`, switch back to it.
    pub fn check_tab(token: u64, select: bool) -> TabMatch {
        // The first request after a capture may queue behind the tab lookup.
        ask(|reply| Request::Tab(token, select, reply), Duration::from_millis(900)).unwrap_or(TabMatch::Unavailable)
    }
    /// Host of the page the field belongs to, when the browser exposes its URL.
    pub fn site(token: u64) -> Option<String> {
        ask(|reply| Request::Site(token, reply), Duration::from_millis(900)).flatten()
    }
    /// How many times `text` appears in the original field (never for password fields).
    pub fn occurrences_in_field(token: u64, text: &str) -> Option<usize> {
        let text = text.to_string();
        ask(|reply| Request::Occurrences(token, text, reply), Duration::from_millis(500)).flatten()
    }
    /// `Some(true)` when the original field still has the selection seen at start.
    pub fn selection_unchanged(token: u64) -> Option<bool> {
        ask(|reply| Request::Selection(token, reply), Duration::from_millis(500)).flatten()
    }
    pub fn check_focus(token: u64, restore: bool) -> FieldMatch {
        let (reply, response) = mpsc::channel();
        let deadline = Instant::now() + Duration::from_millis(400);
        if TRACKER.get().is_some_and(|tracker| tracker.try_send(Request::Focus(token, restore, deadline, reply)).is_ok()) {
            response.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap_or(FieldMatch::Unknown)
        } else {
            FieldMatch::Unknown
        }
    }

    pub fn focus(token: u64, restore: bool) -> bool {
        check_focus(token, restore) == FieldMatch::Same
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn windows_accessibility_identifies_text_fields_instead_of_their_host_window() {
            std::thread::spawn(|| unsafe {
                use windows::{
                    core::w,
                    Win32::UI::WindowsAndMessaging::{
                        CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_CHILD, WS_POPUP,
                    },
                };
                CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
                let automation: IUIAutomation =
                    CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap();
                let parent = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    w!("Whispera focus fixture"),
                    WS_POPUP,
                    0,
                    0,
                    10,
                    10,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                let edit = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("EDIT"),
                    w!(""),
                    WS_CHILD,
                    0,
                    0,
                    10,
                    10,
                    Some(parent),
                    None,
                    None,
                    None,
                )
                .unwrap();
                let field = automation.ElementFromHandle(edit).unwrap();
                let host = automation.ElementFromHandle(parent).unwrap();
                assert_eq!(field.CurrentControlType().unwrap(), UIA_EDIT_CONTROL_TYPE_ID);
                assert!(!automation.CompareElements(&host, &field).unwrap().as_bool());
                assert!(automation
                    .CompareElements(&field, &field.clone())
                    .unwrap()
                    .as_bool());
                assert!(belongs_to_window(&automation, &field, parent));
                let other = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    w!("Other paste fixture"),
                    WS_POPUP,
                    0,
                    0,
                    10,
                    10,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                assert!(!belongs_to_window(&automation, &field, other));
                DestroyWindow(other).unwrap();
                DestroyWindow(edit).unwrap();
                DestroyWindow(parent).unwrap();
            })
            .join()
            .unwrap();
        }
    }
}
#[cfg(target_os = "windows")]
pub use platform::*;

/// Non-overlapping occurrences of `needle` in a field's text, ignoring the
/// carriage returns editors add or drop. `None` for an empty dictation.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn occurrences(haystack: &str, needle: &str) -> Option<usize> {
    let needle = needle.replace('\r', "");
    let needle = needle.trim();
    if needle.is_empty() {
        return None;
    }
    Some(haystack.replace('\r', "").matches(needle).count())
}

#[cfg(test)]
mod occurrence_tests {
    #[test]
    fn counts_the_dictation_regardless_of_line_endings() {
        assert_eq!(super::occurrences("hola\r\nmundo hola", "hola"), Some(2));
        assert_eq!(super::occurrences("uno\ndos", "uno\r\ndos "), Some(1));
        assert_eq!(super::occurrences("abc", "   "), None);
        assert_eq!(super::occurrences("", "abc"), Some(0));
    }
}
