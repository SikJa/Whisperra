//! Puts a finished dictation where it belongs: the original field, the clipboard,
//! or nowhere, following the delivery plan (mode, global settings, app/site rule).
//!
//! The paste path keeps the previous guarantees: the text is verified on the
//! clipboard before the paste, the paste keys are sent at most once, and on any
//! doubt about the destination nothing is pasted and the text stays copied.
//! Enter is pressed only for "dictate and send", only after the text is
//! confirmed inside the original field.
use serde::Serialize;
use std::sync::Mutex;
use std::time::Duration;
use tauri::Manager;
use tauri_plugin_clipboard_manager::ClipboardExt;

use crate::dictation_options::{self, AppContext, PasteKeys, Plan, TakeMode};
use crate::storage::Store;

pub struct Failure {
    pub message: String,
    /// The text is safely on the clipboard.
    pub copied: bool,
    /// A destination was identified; the paste itself is what failed.
    pub had_target: bool,
}

pub struct Report {
    pub pasted: bool,
    /// Something the user asked for did not happen (Enter not sent), with why.
    pub notice: Option<String>,
}

/// Last delivery, for the settings panel. Never contains dictated text.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastDelivery {
    pub at: i64,
    pub mode: TakeMode,
    /// `pasted` | `sent` | `copied` | `saved` | `failed`
    pub outcome: &'static str,
    pub message: String,
    pub rule: Option<String>,
    pub keys: Option<PasteKeys>,
    pub app: Option<String>,
    pub site: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub platform: &'static str,
    pub clipboard_restore_supported: bool,
    pub app_rules_supported: bool,
    pub edit_supported: bool,
    pub send_supported: bool,
    pub recovery_seconds_left: Option<u64>,
    pub clipboard_last: Option<&'static str>,
    pub clipboard_partial: bool,
    pub last: Option<LastDelivery>,
}

/// Wayland does not tell which application has the focus.
fn app_rules_supported() -> bool {
    #[cfg(target_os = "linux")]
    { !crate::linux::x11::wayland() }
    #[cfg(not(target_os = "linux"))]
    { cfg!(windows) }
}

static LAST: Mutex<Option<LastDelivery>> = Mutex::new(None);

pub fn status() -> Status {
    let clipboard = crate::clipboard_restore::status();
    let windows = cfg!(target_os = "windows");
    Status {
        platform: if windows { "windows" } else if cfg!(target_os = "linux") { "linux" } else { "macos" },
        clipboard_restore_supported: crate::clipboard_restore::supported(),
        app_rules_supported: app_rules_supported(),
        edit_supported: windows,
        send_supported: windows,
        recovery_seconds_left: clipboard.recovery_seconds_left,
        clipboard_last: clipboard.last,
        clipboard_partial: clipboard.partial,
        last: LAST.lock().ok().and_then(|last| last.clone()),
    }
}

fn record(mode: TakeMode, plan: Option<&Plan>, context: &AppContext, outcome: &'static str, message: &str) {
    if let Ok(mut last) = LAST.lock() {
        *last = Some(LastDelivery {
            at: chrono::Utc::now().timestamp_millis(),
            mode,
            outcome,
            message: message.to_string(),
            rule: plan.and_then(|plan| plan.rule.clone()),
            keys: plan.filter(|plan| plan.paste).map(|plan| plan.keys),
            app: context.app.clone(),
            site: context.site.clone(),
        });
    }
}

/// Gives the destination a moment to read the pasted text before the clipboard
/// history opens the clipboard again.
struct CollectionResume;
impl Drop for CollectionResume {
    fn drop(&mut self) {
        crate::library::hold_collection(Duration::from_millis(250));
    }
}

/// Copies with the same retries the transcript copy always used.
fn copy_text(app: &tauri::AppHandle, text: &str) -> bool {
    crate::library::hold_collection(Duration::from_millis(400));
    for attempt in 0..8 {
        if app.clipboard().write_text(text).is_ok() {
            return true;
        }
        if attempt < 7 {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    false
}

fn context_for(target: Option<&crate::paste::Target>, options: &dictation_options::DictationOptions) -> AppContext {
    let Some(target) = target else { return AppContext::default() };
    // The page host is only looked up when a site rule could use it.
    let wants_site = options.rules.iter().any(|rule| rule.enabled && !rule.site.is_empty());
    AppContext {
        app: target.process_name(),
        site: if wants_site { target.site() } else { None },
    }
}

pub fn deliver(
    app: &tauri::AppHandle,
    target: Option<crate::paste::Target>,
    text: &str,
    mode: TakeMode,
    auto_paste: bool,
    auto_copy: bool,
) -> Result<Report, Failure> {
    let options = dictation_options::load(&app.state::<Store>());
    let context = context_for(target.as_ref(), &options);
    let plan = dictation_options::resolve(&options, auto_paste, auto_copy, mode, &context);
    let result = deliver_with(app, target, text, &plan, options.restore_delay_ms);
    match &result {
        Ok(report) => {
            let outcome = match (report.pasted, plan.send && report.notice.is_none()) {
                (true, true) => "sent",
                (true, false) => "pasted",
                (false, _) if plan.copy => "copied",
                (false, _) => "saved",
            };
            record(mode, Some(&plan), &context, outcome, report.notice.as_deref().unwrap_or(""));
        }
        Err(failure) => record(mode, Some(&plan), &context, if failure.copied { "copied" } else { "failed" }, &failure.message),
    }
    result
}

fn deliver_with(
    app: &tauri::AppHandle,
    target: Option<crate::paste::Target>,
    value: &str,
    plan: &Plan,
    restore_delay_ms: u32,
) -> Result<Report, Failure> {
    let had_target = target.is_some();
    if !plan.paste {
        if plan.copy && !copy_text(app, value) {
            return Err(Failure {
                message: "Texto guardado; no se pudo copiar automaticamente.".into(),
                copied: false,
                had_target,
            });
        }
        return Ok(Report { pasted: false, notice: None });
    }
    // The clipboard history reads this text once the paste is done.
    crate::library::hold_collection(Duration::from_secs(3));
    let _resume = CollectionResume;
    let mut session = plan.restore.then(crate::clipboard_restore::begin);
    let mut copied = false;
    for attempt in 0..3 {
        if app.clipboard().read_text().ok().as_deref() == Some(value)
            || (app.clipboard().write_text(value).is_ok()
                && app.clipboard().read_text().ok().as_deref() == Some(value))
        {
            copied = true;
            break;
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    if !copied {
        return Err(Failure {
            message: "No se pudo verificar el portapapeles. El texto esta guardado.".into(),
            copied: false,
            had_target,
        });
    }
    if let Some(session) = session.as_mut() {
        if !session.verify_written(|| app.clipboard().read_text().ok().as_deref() == Some(value)) {
            return Err(Failure {
                message: "El portapapeles cambió antes de pegar. Revisá el historial.".into(),
                copied: false,
                had_target,
            });
        }
    }
    let recoverable = |session: Option<crate::clipboard_restore::Session>, message: String| {
        let kept = session.map(|session| session.finish_failed())
            == Some(crate::clipboard_restore::Outcome::KeptForRecovery);
        if kept {
            format!("{message} Tu portapapeles anterior se puede recuperar en Opciones de dictado.")
        } else {
            message
        }
    };
    let Some(target) = target else {
        return Err(Failure {
            message: recoverable(session, "Texto copiado al portapapeles (sin campo de destino al iniciar)".into()),
            copied: true,
            had_target: false,
        });
    };
    let engine = app.state::<crate::engine::Engine>();
    let Ok(_focus) = engine.paste_focus_gate.lock() else {
        return Err(Failure {
            message: recoverable(session, "Destino ocupado. El texto sigue copiado.".into()),
            copied: true,
            had_target: true,
        });
    };
    let options = crate::paste::PasteOptions {
        keys: plan.keys,
        require_selection: plan.edit,
        measure: plan.send,
    };
    match crate::paste::deliver_text(target, value, options) {
        Err(message) => Err(Failure {
            message: recoverable(session, message),
            copied: true,
            had_target: true,
        }),
        Ok(delivered) => {
            crate::trace::mark("evento de pegado enviado");
            let notice = if plan.send {
                crate::paste::send_enter_verified(target, value, delivered).err()
            } else {
                plan.send_blocked
                    .map(|reason| format!("Texto pegado sin Enter: {reason}."))
            };
            if let Some(session) = session {
                let app = app.clone();
                session.finish_pasted(Duration::from_millis(u64::from(restore_delay_ms)), move |sequence| {
                    crate::library::suppress_clipboard_sequence(&app, Some(u64::from(sequence)));
                });
            }
            Ok(Report { pasted: true, notice })
        }
    }
}

fn last_text(app: &tauri::AppHandle) -> Result<String, String> {
    app.state::<Store>()
        .last_transcript()?
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| "Todavía no hay un dictado para repetir".to_string())
}

/// Shortcut: paste the last dictation into the field in front.
pub fn paste_last(app: &tauri::AppHandle) {
    let result = last_text(app).and_then(|text| {
        let settings: crate::storage::Settings = app.state::<Store>().get("settings")?;
        let target = crate::paste::capture();
        deliver(app, target, &text, TakeMode::Repeat, settings.auto_paste, settings.auto_copy)
            .map(|_| ())
            .map_err(|failure| failure.message)
    });
    if let Err(error) = result {
        let _ = app.state::<Store>().event(&format!("Pegar el último dictado: {error}"));
    }
}

/// Shortcut or settings button: copy the last dictation.
pub fn copy_last(app: &tauri::AppHandle) -> Result<(), String> {
    let text = last_text(app)?;
    if !copy_text(app, &text) {
        return Err("No se pudo copiar el último dictado".into());
    }
    record(TakeMode::Repeat, None, &AppContext::default(), "copied", "");
    Ok(())
}

pub fn recover_clipboard(app: &tauri::AppHandle) -> Result<(), String> {
    let sequence = crate::clipboard_restore::recover()?;
    crate::library::suppress_clipboard_sequence(app, Some(u64::from(sequence)));
    let _ = app.state::<Store>().event("Portapapeles anterior recuperado");
    Ok(())
}
