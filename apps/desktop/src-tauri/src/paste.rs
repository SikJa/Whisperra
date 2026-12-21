#[cfg(target_os = "macos")]
#[path = "macos/paste.rs"]
mod platform;
#[cfg(target_os = "macos")]
pub use platform::*;

#[cfg(target_os = "windows")]
mod platform {
    use windows::Win32::{
        Foundation::HWND,
        System::Threading::{AttachThreadInput, GetCurrentThreadId},
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, SendInput, SetFocus, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
                KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL,
                VK_INSERT, VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT, VK_V,
            },
            WindowsAndMessaging::{
                BringWindowToTop, GetAncestor, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo,
                GetWindowThreadProcessId, IsChild, IsIconic, IsWindow, SendMessageTimeoutW,
                SetForegroundWindow, ShowWindow, GA_ROOTOWNER, GUITHREADINFO, SMTO_ABORTIFHUNG,
                SMTO_NORMAL, SW_RESTORE, WM_NULL,
            },
        },
    };
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    /// Total time to bring the original window/field back before giving up (as before: 10 × 140 ms).
    const RESTORE_BUDGET: std::time::Duration = std::time::Duration::from_millis(1400);
    /// While inside this window, insist on the exact original field (as before: 5 attempts).
    const EXACT_FIELD_WINDOW: std::time::Duration = std::time::Duration::from_millis(700);

    fn compatible_field(evidence: crate::paste_focus::FieldMatch, same_native_focus: bool, stayed_in_front: bool, native_edit: bool) -> bool {
        match evidence {
            crate::paste_focus::FieldMatch::Same => true,
            crate::paste_focus::FieldMatch::Different => false,
            crate::paste_focus::FieldMatch::Unknown => same_native_focus && (stayed_in_front || native_edit),
        }
    }
    /// Waits until the target window's thread has processed its pending messages (the
    /// activation included) instead of sleeping a fixed 60 ms, then leaves a short margin for
    /// the cross-process focus hand-off of browsers/Electron before Ctrl+V is queued.
    unsafe fn settle(hwnd: HWND) {
        let mut result = 0usize;
        let _ = SendMessageTimeoutW(
            hwnd,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            100,
            Some(&mut result),
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    #[derive(Clone, Copy)]
    #[cfg_attr(test, derive(Debug, PartialEq))]
    pub struct Target {
        hwnd: isize,
        focus: isize,
        pid: u32,
        field: Option<u64>,
        /// Browser tab that was in front at capture (UI Automation token).
        tab: Option<u64>,
    }
    #[cfg(test)]
    impl Target {
        pub(crate) fn fixture(field: u64) -> Self {
            Self { hwnd: 1, focus: 1, pid: 1, field: Some(field), tab: None }
        }
    }
    impl Target {
        /// Executable file name of the destination, lowercased.
        pub fn process_name(&self) -> Option<String> {
            unsafe {
                let mut pid = 0;
                GetWindowThreadProcessId(HWND(self.hwnd as _), Some(&mut pid));
                if pid != self.pid {
                    return None;
                }
            }
            crate::app_identity::process_file_name(self.pid)
        }
        /// Host of the page the original field belongs to (browsers only).
        pub fn site(&self) -> Option<String> {
            self.field.and_then(crate::paste_focus::site)
        }
    }

    /// How a verified paste is sent.
    #[derive(Clone, Copy)]
    pub struct PasteOptions {
        pub keys: crate::dictation_options::PasteKeys,
        /// Paste only over the selection seen when the take started.
        pub require_selection: bool,
        /// Count the text in the field first, to verify an insertion afterwards.
        pub measure: bool,
    }
    impl Default for PasteOptions {
        fn default() -> Self {
            Self { keys: crate::dictation_options::PasteKeys::CtrlV, require_selection: false, measure: false }
        }
    }
    /// What is known right after the paste keys were sent.
    #[derive(Clone, Copy, Default)]
    pub struct Delivered {
        occurrences_before: Option<usize>,
    }

    fn key_input(vk: VIRTUAL_KEY, up: bool) -> INPUT {
        let mut flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS::default() };
        if vk == VK_INSERT {
            // The navigation Insert key, not numeric keypad 0.
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() },
            },
        }
    }
    fn chord(keys: crate::dictation_options::PasteKeys) -> Vec<INPUT> {
        use crate::dictation_options::PasteKeys;
        let held: &[VIRTUAL_KEY] = match keys {
            PasteKeys::CtrlV => &[VK_CONTROL, VK_V],
            PasteKeys::CtrlShiftV => &[VK_CONTROL, VK_SHIFT, VK_V],
            PasteKeys::ShiftInsert => &[VK_SHIFT, VK_INSERT],
        };
        held.iter()
            .map(|vk| key_input(*vk, false))
            .chain(held.iter().rev().map(|vk| key_input(*vk, true)))
            .collect()
    }
    pub fn prefers_video_path(target: Target) -> bool {
        use windows::{core::PWSTR, Win32::{Foundation::CloseHandle, System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION}}};
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(HWND(target.hwnd as _), Some(&mut pid));
            if pid != target.pid { return false; }
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false; };
            let mut buffer = [0u16; 32768];
            let mut size = buffer.len() as u32;
            let result = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut size);
            let _ = CloseHandle(process);
            result.is_ok() && super::path_only_video_app(&String::from_utf16_lossy(&buffer[..size as usize]))
        }
    }
    // WebView/Electron child controls can belong to a renderer process. Window
    // ancestry proves a child control belongs to our target, and same-PID root
    // ownership also accepts owned dialogs/popups of the same window.
    unsafe fn field_belongs_to(hwnd: HWND, focus: HWND) -> bool {
        if !IsWindow(Some(focus)).as_bool() {
            return false;
        }
        if focus == hwnd || IsChild(hwnd, focus).as_bool() {
            return true;
        }
        let mut hwnd_pid = 0;
        let mut focus_pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut hwnd_pid));
        GetWindowThreadProcessId(focus, Some(&mut focus_pid));
        hwnd_pid != 0 && hwnd_pid == focus_pid && GetAncestor(focus, GA_ROOTOWNER) == hwnd
    }
    // A renderer HWND can host many unrelated fields. Accept a native HWND as
    // the exact target only when that HWND identifies a text control itself.
    unsafe fn native_edit_control(hwnd: HWND, focus: HWND) -> bool {
        if hwnd == focus || !field_belongs_to(hwnd, focus) {
            return false;
        }
        let mut class = [0u16; 96];
        let len = GetClassNameW(focus, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..len]).to_ascii_lowercase();
        class == "edit" || class.starts_with("richedit") || class.starts_with("windowsforms10.edit.")
    }
    fn modifiers_down() -> bool {
        unsafe {
            [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
                .iter()
                .any(|key| GetAsyncKeyState(key.0 as i32) < 0)
        }
    }
    fn wait_modifiers_released(deadline: std::time::Instant) -> Result<(), String> {
        while modifiers_down() {
            if std::time::Instant::now() >= deadline {
                return Err(
                    "Solta las teclas del atajo para pegar. El texto sigue copiado.".into(),
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Ok(())
    }
    fn verify_clipboard(expected: &str) -> Result<(), String> {
        for retry in 0..10 {
            match clipboard_win::get_clipboard::<String, _>(clipboard_win::formats::Unicode) {
                Ok(value) if value == expected => return Ok(()),
                Ok(_) => {
                    return Err(
                        "El portapapeles cambio antes del pegado. La transcripcion sigue en el historial."
                            .into(),
                    );
                }
                Err(_) if retry < 9 => {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                Err(_) => {
                    return Err(
                        "No se pudo verificar el portapapeles antes de pegar. El texto sigue copiado."
                            .into(),
                    );
                }
            }
        }
        unreachable!()
    }
    unsafe fn activate_window(hwnd: HWND, thread: u32, focus: HWND, has_uia_field: bool) {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let current = GetCurrentThreadId();
        let foreground_thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let focus_thread = GetWindowThreadProcessId(focus, None);
        let mut attached = Vec::with_capacity(3);
        for id in [foreground_thread, thread, focus_thread] {
            if id != 0
                && id != current
                && !attached.contains(&id)
                && AttachThreadInput(current, id, true).as_bool()
            {
                attached.push(id);
            }
        }
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if !has_uia_field && field_belongs_to(hwnd, focus) {
            let _ = SetFocus(Some(focus));
        }
        for id in attached.into_iter().rev() {
            let _ = AttachThreadInput(current, id, false);
        }
    }
    pub fn capture() -> Option<Target> {
        capture_with(false)
    }
    /// Capture for "edit the selection": also fingerprints the selected text.
    pub fn capture_for_edit() -> Option<Target> {
        capture_with(true)
    }
    fn capture_with(selection: bool) -> Option<Target> {
        unsafe {
            let hwnd = GetForegroundWindow();
            let mut pid = 0;
            let thread = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if thread == 0 || pid == std::process::id() {
                return None;
            }
            let browser = crate::app_identity::process_file_name(pid)
                .is_some_and(|name| crate::app_identity::is_browser(&name));
            let captured = crate::paste_focus::capture_context(
                hwnd.0 as isize,
                pid,
                crate::paste_focus::CaptureFlags { browser, selection },
            );
            let tracked = captured.field;
            let mut info = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            GetGUIThreadInfo(thread, &mut info).ok()?;
            if let Some(field) = tracked {
                info.hwndFocus = HWND(field.focus as _);
            }
            // Store/UWP frames host their input in another process and report no
            // focused control; the top-level window is then the paste target.
            if info.hwndFocus.0.is_null() {
                info.hwndFocus = hwnd;
            }
            if !field_belongs_to(hwnd, info.hwndFocus) {
                return None;
            }
            Some(Target {
                hwnd: hwnd.0 as isize,
                focus: info.hwndFocus.0 as isize,
                pid,
                field: tracked.map(|field| field.token),
                tab: captured.tab,
            })
        }
    }
    pub fn restore_and_paste(target: Target) -> Result<(), String> {
        // Clipboard panel paste always restores target activation/field after hiding the panel
        // so hiding our window never races Ctrl+V against the target app's WM_ACTIVATE.
        restore_and_paste_checked(target, None, false, PasteOptions::default()).map(|_| ())
    }
    #[allow(dead_code)]
    pub fn restore_and_paste_text(target: Target, expected: &str) -> Result<(), String> {
        restore_and_paste_checked(target, Some(expected), true, PasteOptions::default()).map(|_| ())
    }
    /// Dictation paste with the chord, selection and verification the delivery plan asks for.
    pub fn deliver_text(target: Target, expected: &str, options: PasteOptions) -> Result<Delivered, String> {
        restore_and_paste_checked(target, Some(expected), true, options)
    }
    /// Presses Enter once, only after the dictation is confirmed inside the
    /// original field and that field still has the keyboard focus.
    pub fn send_enter_verified(target: Target, expected: &str, delivered: Delivered) -> Result<(), String> {
        let field = target
            .field
            .ok_or("No se identificó el campo de destino; no se envió Enter.")?;
        let before = delivered
            .occurrences_before
            .ok_or("El campo no permite comprobar la entrega; no se envió Enter.")?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
        loop {
            let now = crate::paste_focus::occurrences_in_field(field, expected);
            if now.is_some_and(|count| count > before) {
                break;
            }
            if std::time::Instant::now() >= deadline {
                return Err("No se pudo comprobar que el texto llegó al campo; no se envió Enter.".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
        let hwnd = HWND(target.hwnd as _);
        wait_modifiers_released(std::time::Instant::now() + std::time::Duration::from_secs(2))?;
        unsafe {
            if GetForegroundWindow() != hwnd
                || crate::paste_focus::check_focus(field, false) != crate::paste_focus::FieldMatch::Same
            {
                return Err("El campo original perdió el foco; no se envió Enter.".into());
            }
            if let Some(tab) = target.tab {
                if crate::paste_focus::check_tab(tab, false) == crate::paste_focus::TabMatch::Different {
                    return Err("Cambió la pestaña; no se envió Enter.".into());
                }
            }
            let inputs = [key_input(VK_RETURN, false), key_input(VK_RETURN, true)];
            if SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) != inputs.len() as u32 {
                return Err("Windows bloqueó la tecla Enter; el texto ya está pegado.".into());
            }
        }
        crate::trace::mark("enter enviado");
        Ok(())
    }
    fn restore_and_paste_checked(
        target: Target,
        expected: Option<&str>,
        allow_in_place: bool,
        options: PasteOptions,
    ) -> Result<Delivered, String> {
        unsafe {
            let hwnd = HWND(target.hwnd as _);
            let mut pid = 0;
            let thread = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if !IsWindow(Some(hwnd)).as_bool() || pid != target.pid {
                return Err(
                    "El destino original ya no existe. Texto conservado en el portapapeles.".into(),
                );
            }
            // The stop shortcut is handled on key-down. Do not turn Ctrl+V into
            // Alt+Ctrl+V (or release a physical key on the user's behalf).
            let mod_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            wait_modifiers_released(mod_deadline)?;
            let focus = HWND(target.focus as _);
            // A dictation destination that never left the front has no activation to wait for:
            // skip AttachThreadInput / SetForegroundWindow / SetFocus / UIA SetFocus
            // so we never disrupt caret or selection in the active editor.
            let mut stayed_in_front =
                allow_in_place && GetForegroundWindow() == hwnd && !IsIconic(hwnd).as_bool();
            if !stayed_in_front {
                activate_window(hwnd, thread, focus, target.field.is_some());
                if let Some(field) = target.field {
                    let _ = crate::paste_focus::focus(field, true);
                }
            }
            let restore_started = std::time::Instant::now();
            let mut attempt = 0u32;
            // Readiness retries (`continue`) re-check without re-activating, as before;
            // only a window that lost the front is activated again.
            let mut reactivate = false;
            let mut verify_native_focus = false;
            let mut field_evidence = crate::paste_focus::FieldMatch::Unknown;
            let mut tab_logged = false;
            while attempt == 0 || restore_started.elapsed() < RESTORE_BUDGET {
                if reactivate {
                    reactivate = false;
                    stayed_in_front = false;
                    std::thread::sleep(std::time::Duration::from_millis(40));
                    activate_window(hwnd, thread, focus, target.field.is_some());
                    if let Some(field) = target.field {
                        let _ = crate::paste_focus::focus(field, true);
                    }
                }
                attempt += 1;
                if GetForegroundWindow() == hwnd {
                    // Allow the app to process activation before submitting input.
                    if !(stayed_in_front && attempt == 1) {
                        settle(hwnd);
                    }
                    wait_modifiers_released(mod_deadline)?;
                    if GetForegroundWindow() == hwnd {
                        let mut info = GUITHREADINFO {
                            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                            ..Default::default()
                        };
                        if GetGUIThreadInfo(thread, &mut info).is_err() {
                            continue;
                        }
                        if info.hwndFocus.0.is_null() {
                            info.hwndFocus = hwnd;
                        }
                        if !field_belongs_to(hwnd, info.hwndFocus) {
                            // Activation of a renderer can lag behind the top-level
                            // window. Retry readiness, never the actual Ctrl+V.
                            continue;
                        }
                        if expected.is_none() && !stayed_in_front {
                            // Clipboard panel paste retains its window-level fallback.
                            let exact = restore_started.elapsed() < EXACT_FIELD_WINDOW;
                            if exact
                                && target.field.is_none()
                                && info.hwndFocus != focus
                                && field_belongs_to(hwnd, focus)
                            {
                                continue;
                            }
                            if let Some(field) = target.field {
                                // The pre-loop restore can run before activation completes;
                                // restore again now that this window is in front.
                                if !crate::paste_focus::focus(field, false)
                                    && !crate::paste_focus::focus(field, true)
                                    && exact
                                {
                                    continue;
                                }
                            }
                        }
                        wait_modifiers_released(mod_deadline)?;
                        if let Some(expected) = expected {
                            // Read the clipboard before the final focus check, since a busy
                            // clipboard may stall this call. A renderer's HWND is not a field ID.
                            let sequence = clipboard_win::seq_num();
                            verify_clipboard(expected)?;
                            use crate::paste_focus::{FieldMatch, TabMatch};
                            // Same window, another browser tab: switch back through the
                            // tab's own accessibility pattern and verify again; never paste
                            // into whatever tab happens to be in front.
                            let tab = target.tab.map_or(TabMatch::Untracked, |tab| {
                                crate::paste_focus::check_tab(tab, true)
                            });
                            if tab == TabMatch::Different {
                                if !tab_logged {
                                    crate::trace::mark("otra pestaña: volviendo a la original");
                                    tab_logged = true;
                                }
                                stayed_in_front = false;
                                continue;
                            }
                            let evidence = target.field.map_or(FieldMatch::Unknown, |field| {
                                crate::paste_focus::check_focus(field, false)
                            });
                            field_evidence = evidence;
                            // The exact original element having focus proves its tab is shown.
                            if tab == TabMatch::Unavailable && evidence != FieldMatch::Same {
                                return Err("No se pudo confirmar la pestaña original. No se pegó; el texto sigue copiado.".into());
                            }
                            verify_native_focus = evidence == FieldMatch::Unknown;
                            let compatible = compatible_field(evidence, info.hwndFocus == focus, stayed_in_front,
                                !stayed_in_front && verify_native_focus && native_edit_control(hwnd, focus));
                            if !compatible {
                                if attempt == 1 {
                                    crate::trace::mark(if evidence == FieldMatch::Different { "UIA: campo distinto" } else { "foco nativo distinto o perdido" });
                                }
                                stayed_in_front = false;
                                if let Some(field) = target.field {
                                    if GetForegroundWindow() == hwnd {
                                        let _ = crate::paste_focus::focus(field, true);
                                    }
                                } else if native_edit_control(hwnd, focus) {
                                    activate_window(hwnd, thread, focus, false);
                                } else {
                                    break;
                                }
                                continue;
                            }
                            if sequence != clipboard_win::seq_num() {
                                return Err("El portapapeles cambio antes del pegado. La transcripcion sigue en el historial.".into());
                            }
                        }
                        if GetForegroundWindow() == hwnd && !modifiers_down() {
                            if expected.is_some() && verify_native_focus {
                                // Check the actual focused HWND again after clipboard I/O.
                                if GetGUIThreadInfo(thread, &mut info).is_err()
                                    || (info.hwndFocus != focus && !(info.hwndFocus.0.is_null() && focus == hwnd))
                                {
                                    continue;
                                }
                                crate::trace::mark("foco nativo compatible");
                            }
                            crate::trace::mark(if stayed_in_front && attempt == 1 {
                                "foco intacto"
                            } else {
                                "foco restaurado"
                            });
                            let mut delivered = Delivered::default();
                            if options.require_selection {
                                // Replace only the very selection seen at start, in its own field.
                                let unchanged = target.field.and_then(crate::paste_focus::selection_unchanged);
                                if field_evidence != crate::paste_focus::FieldMatch::Same || unchanged != Some(true) {
                                    return Err(if unchanged.is_none() {
                                        "No había texto seleccionado al empezar o el campo no permite comprobarlo. No se reemplazó nada; el dictado sigue copiado."
                                    } else {
                                        "La selección cambió desde que empezaste. No se reemplazó nada; el dictado sigue copiado."
                                    }.into());
                                }
                            }
                            if options.measure {
                                if let (Some(field), Some(expected)) = (target.field, expected) {
                                    delivered.occurrences_before = crate::paste_focus::occurrences_in_field(field, expected);
                                }
                                if GetForegroundWindow() != hwnd || modifiers_down() {
                                    continue;
                                }
                            }
                            // Submit once only. Retrying the paste could duplicate already inserted text.
                            let inputs = chord(options.keys);
                            if SendInput(&inputs, std::mem::size_of::<INPUT>() as i32)
                                != inputs.len() as u32
                            {
                                return Err("Windows bloqueo el pegado. Puede haber distintos permisos entre las apps; el texto sigue copiado.".into());
                            }
                            return Ok(delivered);
                        }
                    }
                }
                reactivate = true;
            }
            Err(
            "No se pudo verificar o restaurar el campo original. El texto sigue copiado."
                .into(),
        )
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn opaque_uia_identity_is_accepted_only_for_compatible_native_focus() {
            use crate::paste_focus::FieldMatch::{Different, Same, Unknown};
            assert!(compatible_field(Unknown, true, true, false));
            assert!(compatible_field(Unknown, true, false, true));
            assert!(!compatible_field(Unknown, false, true, false));
            assert!(!compatible_field(Different, true, true, true));
            assert!(compatible_field(Same, false, false, false));
        }

        #[test]
        fn paste_chords_press_and_release_in_order() {
            use crate::dictation_options::PasteKeys;
            let keys = |inputs: Vec<INPUT>| -> Vec<(u16, bool, bool)> {
                inputs
                    .iter()
                    .map(|input| unsafe {
                        let ki = input.Anonymous.ki;
                        (ki.wVk.0, ki.dwFlags.contains(KEYEVENTF_KEYUP), ki.dwFlags.contains(KEYEVENTF_EXTENDEDKEY))
                    })
                    .collect()
            };
            assert_eq!(
                keys(chord(PasteKeys::CtrlV)),
                vec![(VK_CONTROL.0, false, false), (VK_V.0, false, false), (VK_V.0, true, false), (VK_CONTROL.0, true, false)]
            );
            assert_eq!(
                keys(chord(PasteKeys::ShiftInsert)),
                vec![(VK_SHIFT.0, false, false), (VK_INSERT.0, false, true), (VK_INSERT.0, true, true), (VK_SHIFT.0, true, false)]
            );
            assert_eq!(keys(chord(PasteKeys::CtrlShiftV)).len(), 6);
        }

        #[test]
        fn native_field_validation_rejects_another_window_and_destroyed_controls() {
            use windows::{
                core::w,
                Win32::UI::WindowsAndMessaging::{
                    CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_CHILD, WS_POPUP,
                },
            };
            unsafe {
                let create = |parent: Option<HWND>| {
                    CreateWindowExW(
                        WINDOW_EX_STYLE::default(),
                        w!("STATIC"),
                        w!("Whispera paste fixture"),
                        if parent.is_some() { WS_CHILD } else { WS_POPUP },
                        0,
                        0,
                        10,
                        10,
                        parent,
                        None,
                        None,
                        None,
                    )
                    .unwrap()
                };
                let first = create(None);
                let second = create(None);
                let field = create(Some(first));
                assert!(field_belongs_to(first, first));
                assert!(field_belongs_to(first, field));
                assert!(!field_belongs_to(second, field));
                DestroyWindow(field).unwrap();
                assert!(!field_belongs_to(first, field));
                DestroyWindow(first).unwrap();
                DestroyWindow(second).unwrap();
            }
        }
    }
}
#[cfg(target_os = "windows")]
pub use platform::*;

// Do not infer file support from a window title or alter pastes in other IDEs.
fn path_only_video_app(executable: &str) -> bool {
    executable.rsplit(['/', '\\']).next().is_some_and(|name| name.eq_ignore_ascii_case("antigravity.exe"))
}
#[cfg(target_os = "macos")]
pub fn prefers_video_path(_target: Target) -> bool { false }

#[cfg(test)]
mod video_path_tests {
    #[test]
    fn matches_only_known_executable() {
        assert!(super::path_only_video_app(r"C:\Apps\Antigravity\Antigravity.exe"));
        assert!(!super::path_only_video_app(r"C:\Antigravity\Codex.exe"));
        assert!(!super::path_only_video_app("Code.exe"));
    }
}
