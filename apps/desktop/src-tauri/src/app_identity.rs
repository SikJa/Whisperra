//! Identifies the application (and, for browsers, the web site) a dictation targets.
//! Only executable file names and URL hosts are derived; no window titles, paths
//! or page contents are kept or logged.

/// The file name of an executable path, lowercased (`C:\Apps\Code.exe` -> `code.exe`).
pub fn exe_name(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .trim()
        .to_ascii_lowercase()
}

/// Comparable application name: lowercase file name without `.exe`.
pub fn app_stem(name: &str) -> String {
    let name = exe_name(name);
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

const BROWSERS: &[&str] = &[
    "chrome", "msedge", "brave", "vivaldi", "opera", "firefox", "chromium", "arc",
    "librewolf", "waterfox", "zen", "thorium", "floorp",
];

/// Terminals where an automatic Enter would run a command.
const TERMINALS: &[&str] = &[
    "windowsterminal", "wt", "openconsole", "conhost", "cmd", "powershell", "pwsh",
    "mintty", "putty", "kitty", "wezterm-gui", "alacritty", "hyper", "tabby", "conemu",
    "conemu64", "cmder", "wsl", "bash", "mobaxterm", "termius", "warp",
    "gnome-terminal-server", "kgx", "ptyxis", "konsole", "xfce4-terminal", "xterm", "foot",
    "ghostty", "tilix", "terminator",
];

pub fn is_browser(name: &str) -> bool {
    BROWSERS.contains(&app_stem(name).as_str())
}

pub fn is_terminal(name: &str) -> bool {
    TERMINALS.contains(&app_stem(name).as_str())
}

/// Paste chord a terminal documents by default when Ctrl+V does not paste there.
/// `None` keeps Ctrl+V (Windows Terminal, the classic console, PowerShell, cmd).
pub fn terminal_paste_keys(name: &str) -> Option<crate::dictation_options::PasteKeys> {
    use crate::dictation_options::PasteKeys;
    match app_stem(name).as_str() {
        // On Linux Shift+Insert pastes the mouse selection, not the clipboard.
        "kitty" | "gnome-terminal-server" | "kgx" | "ptyxis" | "konsole" | "xfce4-terminal" | "foot"
        | "ghostty" | "tilix" | "terminator" if cfg!(target_os = "linux") => Some(PasteKeys::CtrlShiftV),
        // Git Bash (mintty) and PuTTY paste with Shift+Insert; Ctrl+V sends a literal ^V.
        "mintty" | "putty" | "kitty" => Some(PasteKeys::ShiftInsert),
        // Alacritty and WezTerm bind paste to Ctrl+Shift+V.
        "alacritty" | "wezterm-gui" => Some(PasteKeys::CtrlShiftV),
        _ => None,
    }
}

/// The host of an http(s) URL, only when it is unambiguous. URLs with credentials,
/// IPv6 literals or unusual characters are refused instead of guessed.
pub fn url_host(url: &str) -> Option<String> {
    let lower = url.trim().to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.contains('@') || authority.starts_with('[') {
        return None;
    }
    let host = authority.split(':').next()?;
    valid_host(host).then(|| host.to_string())
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

/// A site rule as typed by the user ("https://Mail.Google.com/inbox", "*.slack.com")
/// reduced to a host. Returns an empty string when it is not a usable host.
pub fn normalize_site(input: &str) -> String {
    let mut value = input.trim().to_ascii_lowercase();
    for scheme in ["https://", "http://"] {
        if let Some(rest) = value.strip_prefix(scheme) {
            value = rest.to_string();
        }
    }
    let value = value.strip_prefix("*.").unwrap_or(&value);
    let host = value
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    if valid_host(host) {
        host.to_string()
    } else {
        String::new()
    }
}

/// `mail.google.com` matches the rules `mail.google.com` and `google.com`, never `gle.com`.
pub fn site_matches(host: &str, rule: &str) -> bool {
    let rule = normalize_site(rule);
    !rule.is_empty() && (host == rule || host.ends_with(&format!(".{rule}")))
}

/// Executable file name of a process, lowercased; `None` when Windows does not tell.
#[cfg(target_os = "windows")]
pub fn process_file_name(pid: u32) -> Option<String> {
    use windows::{
        core::PWSTR,
        Win32::{
            Foundation::CloseHandle,
            System::Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
    };
    if pid == 0 {
        return None;
    }
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 32768];
        let mut size = buffer.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(process);
        result.ok()?;
        Some(exe_name(&String::from_utf16_lossy(&buffer[..size as usize])))
    }
}

#[cfg(not(target_os = "windows"))]
pub fn process_file_name(_pid: u32) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation_options::PasteKeys;

    #[test]
    fn executable_names_compare_without_path_case_or_extension() {
        assert_eq!(exe_name(r"C:\Program Files\Google\Chrome\Application\CHROME.EXE"), "chrome.exe");
        assert_eq!(app_stem("Code.exe"), "code");
        assert_eq!(app_stem("code"), "code");
        assert!(is_browser("msedge.exe"));
        assert!(!is_browser("chromedriver.exe"));
        assert!(is_terminal("WindowsTerminal.exe"));
        assert!(!is_terminal("code.exe"));
    }

    #[test]
    fn only_terminals_that_reject_ctrl_v_change_their_paste_chord() {
        assert_eq!(terminal_paste_keys("mintty.exe"), Some(PasteKeys::ShiftInsert));
        assert_eq!(terminal_paste_keys("wezterm-gui.exe"), Some(PasteKeys::CtrlShiftV));
        assert_eq!(terminal_paste_keys("WindowsTerminal.exe"), None);
        assert_eq!(terminal_paste_keys("powershell.exe"), None);
        assert_eq!(terminal_paste_keys("notepad.exe"), None);
    }

    #[test]
    fn hosts_are_taken_only_from_plain_http_urls() {
        assert_eq!(url_host("https://Mail.Google.com/mail/u/0/#inbox").as_deref(), Some("mail.google.com"));
        assert_eq!(url_host("http://localhost:5173/app").as_deref(), Some("localhost"));
        assert_eq!(url_host("https://user:pass@example.com/"), None);
        assert_eq!(url_host("https://[::1]/"), None);
        assert_eq!(url_host("file:///C:/secret.txt"), None);
        assert_eq!(url_host("chrome://settings"), None);
        assert_eq!(url_host("github.com/foo"), None);
        assert_eq!(url_host("https://exa mple.com"), None);
    }

    #[test]
    fn site_rules_match_the_host_and_its_subdomains_only() {
        assert_eq!(normalize_site(" https://*.Slack.com/client "), "slack.com");
        assert_eq!(normalize_site("not a host"), "");
        assert!(site_matches("app.slack.com", "slack.com"));
        assert!(site_matches("slack.com", "SLACK.com"));
        assert!(!site_matches("notslack.com", "slack.com"));
        assert!(!site_matches("slack.com.evil.io", "slack.com"));
        assert!(!site_matches("slack.com", ""));
    }
}
