//! Dictation delivery options: clipboard restoration, extra shortcuts (hold to talk,
//! dictate and send, edit the selection, paste/copy the last dictation), per-mode
//! delivery and per-application / per-site rules.
//!
//! Stored under its own key so the existing `settings` record, its validation and
//! every screen that reads it stay untouched. Defaults reproduce the previous
//! behaviour exactly, except that terminals which do not paste with Ctrl+V get the
//! chord they document.
use serde::{Deserialize, Serialize};
use tauri::Manager;
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Shortcut};

use crate::storage::Store;

pub const KEY: &str = "dictation_options";
const MAX_RULES: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PasteKeys {
    CtrlV,
    CtrlShiftV,
    ShiftInsert,
}

/// How a take was started (or, for `Send`, also how it was stopped).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TakeMode {
    Toggle,
    Hold,
    Send,
    Edit,
    Repeat,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModeDelivery {
    pub toggle: String,
    pub hold: String,
    pub send: String,
    pub edit: String,
    pub repeat: String,
}
impl Default for ModeDelivery {
    fn default() -> Self {
        Self {
            toggle: "inherit".into(),
            hold: "inherit".into(),
            send: "paste".into(),
            edit: "paste".into(),
            repeat: "paste".into(),
        }
    }
}
impl ModeDelivery {
    fn get(&self, mode: TakeMode) -> &str {
        match mode {
            TakeMode::Toggle => &self.toggle,
            TakeMode::Hold => &self.hold,
            TakeMode::Send => &self.send,
            TakeMode::Edit => &self.edit,
            TakeMode::Repeat => &self.repeat,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppRule {
    pub id: String,
    pub enabled: bool,
    pub label: String,
    /// Executable name, e.g. `code.exe` or `code`. Empty with a site: any browser.
    pub app: String,
    /// Host such as `mail.google.com`; matches its subdomains too.
    pub site: String,
    /// `inherit` | `paste` | `copy` | `none`
    pub delivery: String,
    /// `inherit` | `ctrlV` | `ctrlShiftV` | `shiftInsert`
    pub paste_keys: String,
    /// `inherit` | `keep` | `restore`
    pub clipboard: String,
    /// Permit "dictate and send" here even if it is a terminal.
    pub allow_send: bool,
}
impl Default for AppRule {
    fn default() -> Self {
        Self {
            id: String::new(),
            enabled: true,
            label: String::new(),
            app: String::new(),
            site: String::new(),
            delivery: "inherit".into(),
            paste_keys: "inherit".into(),
            clipboard: "inherit".into(),
            allow_send: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DictationOptions {
    pub version: u32,
    /// After a successful paste put back what the clipboard held before.
    pub restore_clipboard: bool,
    /// Time the destination gets to read the pasted text before restoring.
    pub restore_delay_ms: u32,
    /// Keep the recorder open with the reason when a paste or a send did not happen.
    pub notify_delivery_failure: bool,
    pub hold_hotkey: String,
    pub send_hotkey: String,
    pub edit_hotkey: String,
    pub paste_last_hotkey: String,
    pub copy_last_hotkey: String,
    /// Use the paste chord a known terminal documents when Ctrl+V does not paste.
    pub terminal_compat: bool,
    /// Allow "dictate and send" in terminals without a rule (off: never runs commands).
    pub allow_send_in_terminals: bool,
    pub modes: ModeDelivery,
    pub rules: Vec<AppRule>,
}
impl Default for DictationOptions {
    fn default() -> Self {
        Self {
            version: 1,
            restore_clipboard: false,
            restore_delay_ms: 1000,
            notify_delivery_failure: true,
            hold_hotkey: String::new(),
            send_hotkey: String::new(),
            edit_hotkey: String::new(),
            paste_last_hotkey: String::new(),
            copy_last_hotkey: String::new(),
            terminal_compat: true,
            allow_send_in_terminals: false,
            modes: ModeDelivery::default(),
            rules: Vec::new(),
        }
    }
}

/// The extra shortcuts and what each one does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Hold,
    Send,
    Edit,
    PasteLast,
    CopyLast,
}
impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Action::Hold => "Mantener para hablar",
            Action::Send => "Dictar y enviar",
            Action::Edit => "Editar selección",
            Action::PasteLast => "Pegar el último dictado",
            Action::CopyLast => "Copiar el último dictado",
        }
    }
}

fn one_of(value: &str, allowed: &[&str], what: &str) -> Result<(), String> {
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(format!("{what} no admitido"))
    }
}

impl DictationOptions {
    pub fn hotkeys(&self) -> Vec<(Action, &str)> {
        [
            (Action::Hold, self.hold_hotkey.as_str()),
            (Action::Send, self.send_hotkey.as_str()),
            (Action::Edit, self.edit_hotkey.as_str()),
            (Action::PasteLast, self.paste_last_hotkey.as_str()),
            (Action::CopyLast, self.copy_last_hotkey.as_str()),
        ]
        .into_iter()
        .filter(|(_, key)| !key.trim().is_empty())
        .collect()
    }

    /// Trims values and checks every field; rejects instead of silently fixing.
    pub fn normalized(mut self) -> Result<Self, String> {
        self.version = 1;
        if !(300..=5000).contains(&self.restore_delay_ms) {
            return Err("La espera antes de restaurar el portapapeles debe estar entre 300 y 5000 ms".into());
        }
        for key in [
            &mut self.hold_hotkey,
            &mut self.send_hotkey,
            &mut self.edit_hotkey,
            &mut self.paste_last_hotkey,
            &mut self.copy_last_hotkey,
        ] {
            *key = key.trim().to_string();
            if key.len() > 80 {
                return Err("Atajo inválido".into());
            }
        }
        let modes = ["inherit", "paste", "copy"];
        for value in [
            &self.modes.toggle,
            &self.modes.hold,
            &self.modes.send,
            &self.modes.edit,
            &self.modes.repeat,
        ] {
            one_of(value, &modes, "Modo de pegado")?;
        }
        if self.rules.len() > MAX_RULES {
            return Err(format!("Se admiten hasta {MAX_RULES} reglas"));
        }
        let mut seen = std::collections::HashSet::new();
        for rule in &mut self.rules {
            rule.id = rule.id.trim().to_string();
            rule.label = rule.label.trim().chars().take(80).collect();
            rule.app = crate::app_identity::exe_name(&rule.app);
            if rule.id.is_empty() || rule.id.len() > 64 || !seen.insert(rule.id.clone()) {
                return Err("Cada regla necesita un identificador único".into());
            }
            if rule.app.len() > 120
                || rule.app.contains(char::is_whitespace)
                || rule.app.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
            {
                return Err("Escribí el nombre del programa, por ejemplo code.exe".into());
            }
            if !rule.site.trim().is_empty() {
                let site = crate::app_identity::normalize_site(&rule.site);
                if site.is_empty() {
                    return Err("Escribí el sitio como dominio, por ejemplo mail.google.com".into());
                }
                rule.site = site;
            } else {
                rule.site.clear();
            }
            if rule.app.is_empty() && rule.site.is_empty() {
                return Err("Cada regla necesita un programa o un sitio".into());
            }
            one_of(&rule.delivery, &["inherit", "paste", "copy", "none"], "Entrega")?;
            one_of(
                &rule.paste_keys,
                &["inherit", "ctrlV", "ctrlShiftV", "shiftInsert"],
                "Teclas de pegado",
            )?;
            one_of(&rule.clipboard, &["inherit", "keep", "restore"], "Portapapeles")?;
        }
        Ok(self)
    }
}

/// Where the text is going, as far as it can be identified safely.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppContext {
    pub app: Option<String>,
    pub site: Option<String>,
}

/// What a delivery does, after the mode, global settings and the matching rule.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub paste: bool,
    /// Leave the text on the clipboard when it is not pasted.
    pub copy: bool,
    pub keys: PasteKeys,
    pub restore: bool,
    pub send: bool,
    /// Why "dictate and send" will not press Enter, when it was requested.
    pub send_blocked: Option<&'static str>,
    pub edit: bool,
    pub rule: Option<String>,
}

/// The most specific enabled rule: a site rule beats an application rule.
pub fn matching_rule<'a>(options: &'a DictationOptions, context: &AppContext) -> Option<&'a AppRule> {
    let app = context.app.as_deref().map(crate::app_identity::app_stem);
    let same_app = |rule: &AppRule| {
        !rule.app.is_empty()
            && app.as_deref() == Some(crate::app_identity::app_stem(&rule.app).as_str())
    };
    let enabled = || options.rules.iter().filter(|rule| rule.enabled);
    if let Some(host) = context.site.as_deref() {
        // A site rule names its program, or (without one) applies to any browser only.
        let site_rule = enabled().find(|rule| {
            !rule.site.is_empty()
                && crate::app_identity::site_matches(host, &rule.site)
                && if rule.app.is_empty() {
                    context.app.as_deref().is_some_and(crate::app_identity::is_browser)
                } else {
                    same_app(rule)
                }
        });
        if site_rule.is_some() {
            return site_rule;
        }
    }
    enabled().find(|rule| rule.site.is_empty() && same_app(rule))
}

pub fn resolve(
    options: &DictationOptions,
    auto_paste: bool,
    auto_copy: bool,
    mode: TakeMode,
    context: &AppContext,
) -> Plan {
    let rule = matching_rule(options, context);
    let mode_choice = options.modes.get(mode);
    let choice = match rule.map(|rule| rule.delivery.as_str()) {
        Some(value @ ("paste" | "copy" | "none")) => value,
        _ => mode_choice,
    };
    let (paste, copy) = match choice {
        "paste" => (true, auto_copy),
        "copy" => (false, true),
        "none" => (false, false),
        _ => (auto_paste, auto_copy),
    };
    let terminal = context
        .app
        .as_deref()
        .is_some_and(crate::app_identity::is_terminal);
    let keys = match rule.map(|rule| rule.paste_keys.as_str()) {
        Some("ctrlV") => PasteKeys::CtrlV,
        Some("ctrlShiftV") => PasteKeys::CtrlShiftV,
        Some("shiftInsert") => PasteKeys::ShiftInsert,
        _ => context
            .app
            .as_deref()
            .filter(|_| options.terminal_compat)
            .and_then(crate::app_identity::terminal_paste_keys)
            .unwrap_or(PasteKeys::CtrlV),
    };
    let restore = match rule.map(|rule| rule.clipboard.as_str()) {
        Some("keep") => false,
        Some("restore") => true,
        _ => options.restore_clipboard,
    };
    let wants_send = mode == TakeMode::Send;
    let send_blocked = if !wants_send {
        None
    } else if !paste {
        Some("este destino está configurado para no pegar")
    } else if terminal
        && !options.allow_send_in_terminals
        && !rule.is_some_and(|rule| rule.allow_send)
    {
        Some("en terminales Enter ejecutaría un comando; habilitalo con una regla")
    } else {
        None
    };
    Plan {
        paste,
        copy,
        keys,
        restore: restore && paste,
        send: wants_send && send_blocked.is_none(),
        send_blocked,
        edit: mode == TakeMode::Edit,
        rule: rule.map(|rule| rule.id.clone()),
    }
}

/// Whether a finished take may need the delivery path at all (before its target is known).
pub fn may_deliver(options: &DictationOptions, auto_paste: bool, mode: TakeMode) -> bool {
    match options.modes.get(mode) {
        "paste" => true,
        "copy" => options.rules.iter().any(|rule| rule.enabled && rule.delivery == "paste"),
        _ => auto_paste || options.rules.iter().any(|rule| rule.enabled && rule.delivery == "paste"),
    }
}

pub fn load(store: &Store) -> DictationOptions {
    store
        .get::<DictationOptions>(KEY)
        .ok()
        .and_then(|options| options.normalized().ok())
        .unwrap_or_default()
}

/// Shortcut values of the extra actions, for the shortcut capture and conflict checks.
pub fn hotkey_values(app: &tauri::AppHandle) -> Vec<String> {
    load(&app.state::<Store>())
        .hotkeys()
        .into_iter()
        .map(|(_, key)| key.to_string())
        .collect()
}

#[derive(Clone, Copy, Default)]
pub struct HotkeyMap {
    pub hold: Option<Shortcut>,
    pub send: Option<Shortcut>,
    pub edit: Option<Shortcut>,
    pub paste_last: Option<Shortcut>,
    pub copy_last: Option<Shortcut>,
}
pub fn hotkey_map(store: &Store) -> HotkeyMap {
    let options = load(store);
    let parse = |value: &str| {
        (!value.is_empty())
            .then(|| crate::shortcuts::parse(value).ok())
            .flatten()
    };
    HotkeyMap {
        hold: parse(&options.hold_hotkey),
        send: parse(&options.send_hotkey),
        edit: parse(&options.edit_hotkey),
        paste_last: parse(&options.paste_last_hotkey),
        copy_last: parse(&options.copy_last_hotkey),
    }
}

/// A bare printable key would stop the user from typing it anywhere.
fn usable_alone(key: &Shortcut) -> bool {
    !key.mods.is_empty()
        || matches!(
            key.key,
            Code::F1 | Code::F2 | Code::F3 | Code::F4 | Code::F5 | Code::F6 | Code::F7
                | Code::F8 | Code::F9 | Code::F10 | Code::F11 | Code::F12 | Code::F13
                | Code::F14 | Code::F15 | Code::F16 | Code::F17 | Code::F18 | Code::F19
                | Code::F20 | Code::F21 | Code::F22 | Code::F23 | Code::F24 | Code::Pause
                | Code::ScrollLock
        )
}

/// Shortcuts owned by the rest of Whispera that the extra actions must not reuse.
pub fn reserved_hotkeys(app: &tauri::AppHandle) -> Vec<(&'static str, Shortcut)> {
    let store = app.state::<Store>();
    let settings: crate::storage::Settings = store.get("settings").unwrap_or_default();
    let screen: crate::screen::Preferences = store.get("screen_preferences").unwrap_or_default();
    [
        ("el atajo de dictado", settings.hotkey),
        ("el atajo de video", screen.hotkey),
        ("el atajo de captura", screen.image_hotkey),
        ("el atajo del portapapeles", crate::library::hotkey(app)),
        ("el atajo de repetición", crate::replay::hotkey(app)),
        ("Escape", "Escape".to_string()),
    ]
    .into_iter()
    .filter_map(|(label, value)| {
        (!value.is_empty())
            .then(|| crate::shortcuts::parse(&value).ok())
            .flatten()
            .map(|key| (label, key))
    })
    .collect()
}

/// Parses the extra shortcuts and rejects duplicates and clashes with `reserved`.
pub fn check_hotkeys(
    options: &DictationOptions,
    reserved: &[(&'static str, Shortcut)],
) -> Result<Vec<(Action, Shortcut)>, String> {
    let mut parsed: Vec<(Action, Shortcut)> = Vec::new();
    for (action, value) in options.hotkeys() {
        let key = crate::shortcuts::parse(value)
            .map_err(|e| format!("{}: {e}", action.label()))?;
        if !usable_alone(&key) {
            return Err(format!(
                "{}: agregá Ctrl, Alt, Shift o Win, o usá una tecla F",
                action.label()
            ));
        }
        if let Some((label, _)) = reserved.iter().find(|(_, other)| *other == key) {
            return Err(format!("{} coincide con {label}", action.label()));
        }
        if let Some((other, _)) = parsed.iter().find(|(_, other)| *other == key) {
            return Err(format!("{} coincide con {}", action.label(), other.label()));
        }
        parsed.push((action, key));
    }
    Ok(parsed)
}

/// Rejects a change to the main Whispera shortcuts that would reuse an extra one.
pub fn ensure_free(app: &tauri::AppHandle, keys: &[Shortcut]) -> Result<(), String> {
    let options = load(&app.state::<Store>());
    for (action, value) in options.hotkeys() {
        if let Ok(extra) = crate::shortcuts::parse(value) {
            if keys.contains(&extra) {
                return Err(format!(
                    "Ese atajo ya está asignado a «{}» en Opciones de dictado",
                    action.label()
                ));
            }
        }
    }
    Ok(())
}

pub fn register_saved(app: &tauri::AppHandle) {
    for value in hotkey_values(app) {
        if let Err(error) = crate::shortcuts::register(app, &value) {
            let _ = app
                .state::<Store>()
                .event(&format!("Opciones de dictado: {error}"));
        }
    }
}

#[tauri::command]
pub async fn dictation_options_get(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<DictationOptions, String> {
    crate::settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || Ok(load(&app.state::<Store>())))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn dictation_options_save(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    options: DictationOptions,
) -> Result<DictationOptions, String> {
    crate::settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || save(&app, options))
        .await
        .map_err(|e| e.to_string())?
}

fn save(app: &tauri::AppHandle, options: DictationOptions) -> Result<DictationOptions, String> {
    let options = options.normalized()?;
    if app
        .state::<crate::shortcuts::Capture>()
        .active
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err("Terminá de elegir el atajo antes de guardar".into());
    }
    let store = app.state::<Store>();
    let old = load(&store);
    let next = check_hotkeys(&options, &reserved_hotkeys(app))?;
    let previous: Vec<Shortcut> = old
        .hotkeys()
        .into_iter()
        .filter_map(|(_, value)| crate::shortcuts::parse(value).ok())
        .collect();
    let wanted: Vec<Shortcut> = next.iter().map(|(_, key)| *key).collect();
    if previous != wanted {
        let engine = app.state::<crate::engine::Engine>();
        if crate::health::busy(&engine.recorder.snapshot().phase) {
            return Err("Terminá la grabación antes de cambiar los atajos".into());
        }
    }
    let mut added = Vec::new();
    for key in wanted.iter().filter(|key| !previous.contains(key)) {
        if !crate::shortcuts::is_hook_managed(*key) && app.global_shortcut().is_registered(*key) {
            continue;
        }
        if crate::shortcuts::register_key(app, *key).is_err() {
            for key in added {
                let _ = crate::shortcuts::unregister_key(app, key);
            }
            return Err("Otra aplicación usa uno de esos atajos. Elegí otra combinación.".into());
        }
        added.push(*key);
    }
    if let Err(error) = store.put(KEY, &options) {
        for key in added {
            let _ = crate::shortcuts::unregister_key(app, key);
        }
        return Err(error);
    }
    for key in previous.iter().filter(|key| !wanted.contains(key)) {
        let _ = crate::shortcuts::unregister_key(app, *key);
    }
    crate::sync_hotkeys(app);
    Ok(options)
}

#[tauri::command]
pub async fn dictation_options_status(
    window: tauri::WebviewWindow,
) -> Result<crate::delivery::Status, String> {
    crate::settings_window(&window)?;
    Ok(crate::delivery::status())
}

#[tauri::command]
pub async fn dictation_clipboard_recover(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<(), String> {
    crate::settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || crate::delivery::recover_clipboard(&app))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn dictation_copy_last(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<(), String> {
    crate::settings_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || crate::delivery::copy_last(&app))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(app: &str, site: Option<&str>) -> AppContext {
        AppContext {
            app: Some(app.into()),
            site: site.map(Into::into),
        }
    }
    fn rule(id: &str, app: &str, site: &str, delivery: &str) -> AppRule {
        AppRule {
            id: id.into(),
            app: app.into(),
            site: site.into(),
            delivery: delivery.into(),
            ..Default::default()
        }
    }

    #[test]
    fn defaults_reproduce_previous_delivery() {
        let options = DictationOptions::default();
        for (paste, copy) in [(true, true), (true, false), (false, true), (false, false)] {
            let plan = resolve(&options, paste, copy, TakeMode::Toggle, &context("notepad.exe", None));
            assert_eq!((plan.paste, plan.copy), (paste, copy));
            assert_eq!(plan.keys, PasteKeys::CtrlV);
            assert!(!plan.restore && !plan.send && !plan.edit);
        }
        assert_eq!(may_deliver(&options, true, TakeMode::Toggle), true);
        assert_eq!(may_deliver(&options, false, TakeMode::Toggle), false);
        let stored: DictationOptions = serde_json::from_str("{}").unwrap();
        assert_eq!(stored, DictationOptions::default());
    }

    #[test]
    fn rules_override_modes_and_site_rules_beat_app_rules() {
        let mut options = DictationOptions::default();
        options.rules = vec![
            rule("a", "chrome.exe", "", "copy"),
            rule("b", "", "mail.google.com", "paste"),
            rule("c", "keepass.exe", "", "none"),
        ];
        let gmail = resolve(&options, false, true, TakeMode::Toggle, &context("chrome.exe", Some("mail.google.com")));
        assert!(gmail.paste);
        assert_eq!(gmail.rule.as_deref(), Some("b"));
        let other = resolve(&options, true, true, TakeMode::Toggle, &context("chrome.exe", Some("example.com")));
        assert!(!other.paste && other.copy);
        assert_eq!(other.rule.as_deref(), Some("a"));
        let vault = resolve(&options, true, true, TakeMode::Repeat, &context("KeePass.exe", None));
        assert!(!vault.paste && !vault.copy);
        // A site rule without an app applies only to browsers.
        let not_browser = resolve(&options, false, true, TakeMode::Toggle, &context("code.exe", Some("mail.google.com")));
        assert!(!not_browser.paste);
        options.rules[1].enabled = false;
        assert_eq!(matching_rule(&options, &context("chrome.exe", Some("mail.google.com"))).map(|r| r.id.as_str()), Some("a"));
    }

    #[test]
    fn send_never_presses_enter_in_terminals_or_without_paste() {
        let mut options = DictationOptions::default();
        let shell = resolve(&options, true, true, TakeMode::Send, &context("WindowsTerminal.exe", None));
        assert!(!shell.send && shell.send_blocked.is_some() && shell.paste);
        let chat = resolve(&options, true, true, TakeMode::Send, &context("slack.exe", None));
        assert!(chat.send);
        let toggle = resolve(&options, true, true, TakeMode::Toggle, &context("slack.exe", None));
        assert!(!toggle.send && toggle.send_blocked.is_none());
        options.rules = vec![AppRule { allow_send: true, ..rule("t", "windowsterminal", "", "inherit") }];
        assert!(resolve(&options, true, true, TakeMode::Send, &context("WindowsTerminal.exe", None)).send);
        options.rules = vec![rule("x", "slack.exe", "", "copy")];
        let copy_only = resolve(&options, true, true, TakeMode::Send, &context("slack.exe", None));
        assert!(!copy_only.send && !copy_only.paste);
    }

    #[test]
    fn terminal_keys_and_clipboard_restore_follow_options_and_rules() {
        let mut options = DictationOptions::default();
        assert_eq!(resolve(&options, true, true, TakeMode::Toggle, &context("mintty.exe", None)).keys, PasteKeys::ShiftInsert);
        options.terminal_compat = false;
        assert_eq!(resolve(&options, true, true, TakeMode::Toggle, &context("mintty.exe", None)).keys, PasteKeys::CtrlV);
        options.restore_clipboard = true;
        assert!(resolve(&options, true, true, TakeMode::Toggle, &context("notepad.exe", None)).restore);
        // Restoring only makes sense after a paste.
        assert!(!resolve(&options, false, true, TakeMode::Toggle, &context("notepad.exe", None)).restore);
        options.rules = vec![AppRule { clipboard: "keep".into(), paste_keys: "ctrlShiftV".into(), ..rule("k", "notepad.exe", "", "inherit") }];
        let plan = resolve(&options, true, true, TakeMode::Toggle, &context("notepad.exe", None));
        assert!(!plan.restore);
        assert_eq!(plan.keys, PasteKeys::CtrlShiftV);
    }

    #[test]
    fn invalid_options_are_rejected_not_guessed() {
        let mut options = DictationOptions::default();
        options.restore_delay_ms = 50;
        assert!(options.clone().normalized().is_err());
        options.restore_delay_ms = 1000;
        options.modes.toggle = "teleport".into();
        assert!(options.clone().normalized().is_err());
        options.modes.toggle = "inherit".into();
        options.rules = vec![rule("a", "", "", "paste")];
        assert!(options.clone().normalized().is_err());
        options.rules = vec![rule("a", r"C:\x\code.exe", "", "paste")];
        assert_eq!(options.clone().normalized().unwrap().rules[0].app, "code.exe");
        options.rules = vec![rule("a", "code.exe", "", "paste"), rule("a", "x.exe", "", "copy")];
        assert!(options.clone().normalized().is_err());
        options.rules = vec![rule("a", "", "https://Mail.Google.com/u/0", "paste")];
        assert_eq!(options.clone().normalized().unwrap().rules[0].site, "mail.google.com");
        options.rules = vec![rule("a", "", "no es un sitio", "paste")];
        assert!(options.normalized().is_err());
    }

    #[test]
    fn extra_hotkeys_cannot_collide_or_block_typing() {
        let reserved = vec![("el atajo de dictado", crate::shortcuts::parse("Control+Shift+Space").unwrap())];
        let mut options = DictationOptions::default();
        options.hold_hotkey = "Control+Alt+KeyH".into();
        options.paste_last_hotkey = "Control+Alt+KeyV".into();
        assert_eq!(check_hotkeys(&options, &reserved).unwrap().len(), 2);
        options.send_hotkey = "Control+Shift+Space".into();
        assert!(check_hotkeys(&options, &reserved).unwrap_err().contains("dictado"));
        options.send_hotkey = "Control+Alt+KeyH".into();
        assert!(check_hotkeys(&options, &reserved).unwrap_err().contains("Mantener"));
        options.send_hotkey = "KeyQ".into();
        assert!(check_hotkeys(&options, &reserved).is_err());
        options.send_hotkey = "F8".into();
        assert!(check_hotkeys(&options, &reserved).is_ok());
    }
}
