//! Global shortcuts on GNOME Wayland, where applications cannot grab keys. Each one
//! becomes a GNOME custom shortcut that runs `whispera --shortcut <keys>`, which the
//! running instance receives. Other Wayland desktops can bind the same command by hand.
use std::{process::Command, sync::Mutex};
use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut};

const LIST: &str = "org.gnome.settings-daemon.plugins.media-keys";
const ENTRY: &str = "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";
const PREFIX: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/whispera-";
static GATE: Mutex<()> = Mutex::new(());

fn active(key: Shortcut) -> bool {
    // Escape only cancels a capture whose windows have the keyboard; never take it desktop-wide.
    key.key != Code::Escape && super::x11::wayland() && std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|v| v.to_ascii_uppercase().contains("GNOME"))
        && std::env::var_os("WHISPERA_PROFILE_DIR").is_none() // isolated QA never edits the user's desktop
}
fn gsettings(args: &[&str]) -> Result<String, String> {
    let output = Command::new("gsettings").args(args).output().map_err(|e| format!("No se pudo usar gsettings: {e}"))?;
    if !output.status.success() { return Err("GNOME no guardó el atajo".into()); }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
fn paths(value: &str) -> Vec<String> { value.split('\'').skip(1).step_by(2).map(str::to_owned).collect() }
fn path(key: Shortcut) -> String {
    let id: String = key.to_string().chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    format!("{PREFIX}{id}/")
}
fn accelerator(key: Shortcut) -> Option<String> {
    let code = key.key.to_string();
    let name = match key.key {
        Code::Space => "space", Code::Enter => "Return", Code::Tab => "Tab", Code::Backspace => "BackSpace",
        Code::Delete => "Delete", Code::Insert => "Insert", Code::Home => "Home", Code::End => "End",
        Code::PageUp => "Page_Up", Code::PageDown => "Page_Down", Code::ArrowUp => "Up", Code::ArrowDown => "Down",
        Code::ArrowLeft => "Left", Code::ArrowRight => "Right", Code::PrintScreen => "Print", Code::Pause => "Pause",
        Code::Backquote => "grave", Code::Backslash => "backslash", Code::BracketLeft => "bracketleft",
        Code::BracketRight => "bracketright", Code::Comma => "comma", Code::Equal => "equal", Code::Minus => "minus",
        Code::Period => "period", Code::Quote => "apostrophe", Code::Semicolon => "semicolon", Code::Slash => "slash",
        Code::IntlBackslash => "less",
        _ => match code.strip_prefix("Key").or_else(|| code.strip_prefix("Digit")) {
            Some(name) => name,
            None if code.starts_with('F') && code[1..].parse::<u8>().is_ok() => &code,
            None => return None,
        },
    };
    let mut value = String::new();
    for (flag, text) in [(Modifiers::CONTROL, "<Control>"), (Modifiers::ALT, "<Alt>"), (Modifiers::SHIFT, "<Shift>"), (Modifiers::SUPER, "<Super>")] {
        if key.mods.contains(flag) { value.push_str(text); }
    }
    Some(value + &if name.len() == 1 { name.to_ascii_lowercase() } else { name.to_owned() })
}
/// GVariant and the shell-like parser of GNOME both need the path quoted.
fn command(program: &str, key: Shortcut) -> Option<String> {
    (!program.contains(['\'', '"', '\\', '\n'])).then(|| format!("\"{program}\" --shortcut {key}"))
}
fn save(list: &[String]) -> Result<(), String> {
    let value = if list.is_empty() { "@as []".into() } else { format!("['{}']", list.join("', '")) };
    gsettings(&["set", LIST, "custom-keybindings", &value]).map(|_| ())
}
pub fn register(key: Shortcut) -> Result<(), String> {
    if !active(key) { return Ok(()); }
    let _guard = GATE.lock().map_err(|_| "Atajos ocupados")?;
    let binding = accelerator(key).ok_or("GNOME no admite esa tecla como atajo. Elegí otra.")?;
    // An AppImage runs from a temporary mount: its own path is the one that lasts.
    let program = std::env::var("APPIMAGE").ok().map_or_else(|| std::env::current_exe().map(|p| p.to_string_lossy().into_owned()), Ok).map_err(|e| e.to_string())?;
    let command = command(&program, key).ok_or("La ruta de Whispera tiene caracteres no admitidos")?;
    let path = path(key);
    let schema = format!("{ENTRY}:{path}");
    for (name, value) in [("name", format!("Whispera ({key})")), ("command", command), ("binding", binding)] {
        gsettings(&["set", &schema, name, &format!("'{value}'")])?;
    }
    let mut list = paths(&gsettings(&["get", LIST, "custom-keybindings"])?);
    if list.contains(&path) { return Ok(()); }
    list.push(path);
    save(&list)
}
pub fn unregister(key: Shortcut) -> Result<(), String> {
    if !active(key) { return Ok(()); }
    let _guard = GATE.lock().map_err(|_| "Atajos ocupados")?;
    let path = path(key);
    let mut list = paths(&gsettings(&["get", LIST, "custom-keybindings"])?);
    if !list.contains(&path) { return Ok(()); }
    list.retain(|item| *item != path);
    save(&list)?;
    gsettings(&["reset-recursively", &format!("{ENTRY}:{path}")]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortcuts_become_gnome_accelerators_and_survive_the_round_trip() {
        for (value, expected) in [("Control+Shift+Space", "<Control><Shift>space"), ("Alt+KeyZ", "<Alt>z"), ("Super+Digit4", "<Super>4"), ("F9", "F9"), ("PrintScreen", "Print")] {
            let key: Shortcut = value.parse().unwrap();
            assert_eq!(accelerator(key).unwrap(), expected);
            // The command carries this text back to the running instance.
            assert_eq!(key.to_string().parse::<Shortcut>().unwrap(), key);
        }
        let key: Shortcut = "F9".parse().unwrap();
        assert!(command("/opt/it's/whispera", key).is_none());
        assert_eq!(path(key), format!("{PREFIX}f9/"));
    }
    #[test]
    fn existing_user_shortcuts_are_preserved() {
        assert!(paths("@as []\n").is_empty());
        assert_eq!(paths("['/a/', '/b/']\n"), ["/a/", "/b/"]);
    }
}
