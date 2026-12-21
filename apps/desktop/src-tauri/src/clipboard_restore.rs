//! Optional restoration of the clipboard a dictation replaced to paste itself.
//!
//! * Only formats that can be copied byte for byte are kept (Unicode text, HTML,
//!   RTF, PNG, device-independent bitmaps, file lists); Windows synthesizes the
//!   rest. A clipboard holding nothing restorable is left alone.
//! * Content a password manager or private window marks as excluded from
//!   clipboard monitors is never captured: restoring it would drop those marks
//!   and expose it to clipboard histories.
//! * The snapshot lives only in memory, is never logged or written to disk, and
//!   expires.
//! * Restoration happens only if the clipboard still holds what the dictation
//!   wrote (same sequence number): a newer copy by the user always wins.
//! * Back-to-back pastes keep the user's original clipboard, not the previous
//!   dictation.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const RECOVERY_TTL: Duration = Duration::from_secs(300);
const MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    /// Marked by its owner as not for clipboard monitors (password managers).
    Sensitive,
    TooLarge,
    /// Nothing on the clipboard could be copied faithfully.
    Unsupported,
    /// The clipboard stayed locked by another application.
    Busy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Restoration is scheduled after the paste delay.
    Scheduled,
    Restored,
    /// The user (or another app) copied something new; it was kept.
    Changed,
    Skipped(Skip),
    /// A newer dictation took over the snapshot.
    Superseded,
    /// Restoring failed; the snapshot stays available for manual recovery.
    Failed,
    /// The paste did not happen; the snapshot stays available for manual recovery.
    KeptForRecovery,
}
impl Outcome {
    pub fn code(self) -> &'static str {
        match self {
            Outcome::Scheduled => "scheduled",
            Outcome::Restored => "restored",
            Outcome::Changed => "changed",
            Outcome::Skipped(Skip::Sensitive) => "sensitive",
            Outcome::Skipped(Skip::TooLarge) => "tooLarge",
            Outcome::Skipped(Skip::Unsupported) => "unsupported",
            Outcome::Skipped(Skip::Busy) => "busy",
            Outcome::Superseded => "superseded",
            Outcome::Failed => "failed",
            Outcome::KeptForRecovery => "recovery",
        }
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub struct Snapshot {
    items: Vec<(u32, Vec<u8>)>,
    /// Some formats could not be kept (application-private data).
    partial: bool,
}

struct Pending {
    snapshot: Arc<Snapshot>,
    /// Clipboard sequence right after the dictation was written.
    ours: u32,
}

struct State {
    generation: u64,
    pending: Option<Pending>,
    recovery: Option<(Arc<Snapshot>, Instant)>,
    last: Option<Outcome>,
    partial: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    generation: 0,
    pending: None,
    recovery: None,
    last: None,
    partial: false,
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Decides whether a pending snapshot may be written back.
pub(crate) fn may_restore(generation: u64, current_generation: u64, ours: u32, now: Option<u32>) -> Result<(), Outcome> {
    if generation != current_generation {
        return Err(Outcome::Superseded);
    }
    if now != Some(ours) {
        return Err(Outcome::Changed);
    }
    Ok(())
}

/// One dictation's claim on the clipboard.
pub struct Session {
    generation: u64,
    snapshot: Option<Arc<Snapshot>>,
    skip: Option<Skip>,
    ours: Option<u32>,
}

/// Takes the snapshot before the dictation is written to the clipboard.
pub fn begin() -> Session {
    let mut state = state();
    state.generation = state.generation.wrapping_add(1);
    let generation = state.generation;
    let current = platform::sequence();
    if let Some(pending) = state.pending.take() {
        // The clipboard still holds the previous dictation: the user's own content
        // is the snapshot that dictation took, so keep restoring that one.
        if current.is_some() && current == Some(pending.ours) {
            return Session { generation, snapshot: Some(pending.snapshot), skip: None, ours: None };
        }
    }
    match platform::snapshot() {
        Ok(snapshot) => {
            state.partial = snapshot.partial;
            Session { generation, snapshot: Some(Arc::new(snapshot)), skip: None, ours: None }
        }
        Err(skip) => Session { generation, snapshot: None, skip: Some(skip), ours: None },
    }
}

impl Session {
    /// Records the clipboard sequence once the dictation is verified on the clipboard.
    pub fn verify_written(&mut self, verify: impl FnOnce() -> bool) -> bool {
        let before = platform::sequence();
        if !verify() || before != platform::sequence() { return false; }
        self.ours = before;
        true
    }

    /// The paste was sent: restore after `delay` unless something newer arrived.
    /// `on_restored` receives the sequence of the restored clipboard.
    pub fn finish_pasted(
        self,
        delay: Duration,
        on_restored: impl FnOnce(u32) + Send + 'static,
    ) -> Outcome {
        if let Some(skip) = self.skip {
            state().last = Some(Outcome::Skipped(skip));
            return Outcome::Skipped(skip);
        }
        let (Some(snapshot), Some(ours)) = (self.snapshot, self.ours) else {
            state().last = Some(Outcome::Skipped(Skip::Busy));
            return Outcome::Skipped(Skip::Busy);
        };
        let generation = self.generation;
        {
            let mut state = state();
            if state.generation != generation {
                return Outcome::Superseded;
            }
            state.pending = Some(Pending { snapshot, ours });
        }
        let spawned = std::thread::Builder::new()
            .name("whispera-clipboard-restore".into())
            .spawn(move || {
                std::thread::sleep(delay);
                let mut state = state();
                let current_generation = state.generation;
                let Some(ours) = state.pending.as_ref().map(|pending| pending.ours) else { return };
                if let Err(outcome) = may_restore(generation, current_generation, ours, platform::sequence()) {
                    if outcome == Outcome::Changed {
                        state.pending = None;
                        state.last = Some(outcome);
                    }
                    return;
                }
                let pending = state.pending.take().expect("checked above");
                match platform::restore(&pending.snapshot, Some(ours)) {
                    Ok(sequence) => {
                        state.last = Some(Outcome::Restored);
                        drop(state);
                        on_restored(sequence);
                    }
                    Err(Outcome::Changed) => state.last = Some(Outcome::Changed),
                    Err(_) => {
                        state.recovery = Some((pending.snapshot, Instant::now()));
                        state.last = Some(Outcome::Failed);
                    }
                }
            });
        if spawned.is_err() {
            let mut state = state();
            if let Some(pending) = state.pending.take() {
                state.recovery = Some((pending.snapshot, Instant::now()));
            }
            state.last = Some(Outcome::Failed);
            return Outcome::Failed;
        }
        Outcome::Scheduled
    }

    /// The paste did not happen: the dictation stays copied and the previous
    /// clipboard can be recovered on request for a few minutes.
    pub fn finish_failed(self) -> Outcome {
        let mut state = state();
        if let Some(skip) = self.skip {
            state.last = Some(Outcome::Skipped(skip));
            return Outcome::Skipped(skip);
        }
        let Some(snapshot) = self.snapshot else { return Outcome::Skipped(Skip::Busy) };
        if state.generation == self.generation {
            state.pending = None;
            state.recovery = Some((snapshot, Instant::now()));
            state.last = Some(Outcome::KeptForRecovery);
        }
        Outcome::KeptForRecovery
    }
}

pub struct Status {
    pub recovery_seconds_left: Option<u64>,
    pub last: Option<&'static str>,
    pub partial: bool,
}

pub fn status() -> Status {
    let mut state = state();
    if state.recovery.as_ref().is_some_and(|(_, at)| at.elapsed() >= RECOVERY_TTL) {
        state.recovery = None;
    }
    Status {
        recovery_seconds_left: state
            .recovery
            .as_ref()
            .map(|(_, at)| RECOVERY_TTL.saturating_sub(at.elapsed()).as_secs()),
        last: state.last.map(Outcome::code),
        partial: state.partial,
    }
}

/// Puts back the clipboard a failed paste replaced. Explicit user action: it
/// replaces whatever the clipboard holds now.
pub fn recover() -> Result<u32, String> {
    let mut state = state();
    let Some((snapshot, at)) = state.recovery.take() else {
        return Err("No hay un portapapeles anterior para recuperar".into());
    };
    if at.elapsed() >= RECOVERY_TTL {
        return Err("El portapapeles anterior ya no está disponible".into());
    }
    // A pending automatic restore must not run on top of this one.
    state.generation = state.generation.wrapping_add(1);
    state.pending = None;
    match platform::restore(&snapshot, None) {
        Ok(sequence) => {
            state.last = Some(Outcome::Restored);
            Ok(sequence)
        }
        Err(_) => {
            state.recovery = Some((snapshot, at));
            Err("El portapapeles está ocupado por otra aplicación. Probá de nuevo.".into())
        }
    }
}

pub fn supported() -> bool {
    cfg!(target_os = "windows")
}

#[cfg(target_os = "windows")]
mod platform {
    use super::{Outcome, Skip, Snapshot, MAX_BYTES};
    use clipboard_win::formats::{
        CF_BITMAP, CF_DIB, CF_DIBV5, CF_ENHMETAFILE, CF_HDROP, CF_LOCALE, CF_METAFILEPICT,
        CF_OEMTEXT, CF_PALETTE, CF_TEXT, CF_UNICODETEXT,
    };

    pub fn sequence() -> Option<u32> {
        clipboard_win::seq_num().map(|n| n.get())
    }

    fn dword(format: u32) -> Option<u32> {
        let mut buffer = Vec::new();
        clipboard_win::raw::get_vec(format, &mut buffer).ok()?;
        (buffer.len() >= 4).then(|| u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]))
    }

    /// Formats Windows derives from others: restoring the source brings them back.
    fn synthesized_or_gdi(format: u32, has_dibv5: bool) -> bool {
        matches!(format, CF_TEXT | CF_OEMTEXT | CF_BITMAP | CF_PALETTE | CF_METAFILEPICT | CF_ENHMETAFILE)
            || (format == CF_DIB && has_dibv5)
    }

    pub fn snapshot() -> Result<Snapshot, Skip> {
        let _clipboard = clipboard_win::Clipboard::new_attempts(10).map_err(|_| Skip::Busy)?;
        let formats: Vec<u32> = clipboard_win::EnumFormats::new().collect();
        if formats.is_empty() {
            return Ok(Snapshot { items: Vec::new(), partial: false });
        }
        let named = |name: &str| clipboard_win::register_format(name).map(|f| f.get());
        for marker in ["ExcludeClipboardContentFromMonitorProcessing", "Clipboard Viewer Ignore"] {
            if named(marker).is_some_and(|format| formats.contains(&format)) {
                return Err(Skip::Sensitive);
            }
        }
        for flag in ["CanIncludeInClipboardHistory", "CanUploadToCloudClipboard"] {
            if let Some(format) = named(flag).filter(|format| formats.contains(format)) {
                if dword(format) == Some(0) {
                    return Err(Skip::Sensitive);
                }
            }
        }
        let byte_formats: Vec<u32> = ["HTML Format", "Rich Text Format", "PNG", "Preferred DropEffect"]
            .into_iter()
            .filter_map(named)
            .collect();
        let has_dibv5 = formats.contains(&CF_DIBV5);
        let mut items = Vec::new();
        let mut total = 0usize;
        let mut partial = false;
        for format in formats {
            if synthesized_or_gdi(format, has_dibv5) {
                continue;
            }
            let keep = matches!(format, CF_UNICODETEXT | CF_HDROP | CF_LOCALE | CF_DIBV5 | CF_DIB)
                || byte_formats.contains(&format);
            if !keep {
                partial = true;
                continue;
            }
            let mut data = Vec::new();
            if clipboard_win::raw::get_vec(format, &mut data).is_err() {
                partial = true;
                continue;
            }
            total = total.saturating_add(data.len());
            if total > MAX_BYTES {
                return Err(Skip::TooLarge);
            }
            items.push((format, data));
        }
        if items.is_empty() {
            return Err(Skip::Unsupported);
        }
        Ok(Snapshot { items, partial })
    }

    pub fn restore(snapshot: &Snapshot, expected: Option<u32>) -> Result<u32, Outcome> {
        {
            let _clipboard = clipboard_win::Clipboard::new_attempts(10).map_err(|_| Outcome::Failed)?;
            // Recheck inside OpenClipboard: another process could have copied while we waited.
            if expected.is_some() && expected != sequence() {
                return Err(Outcome::Changed);
            }
            clipboard_win::raw::empty().map_err(|_| Outcome::Failed)?;
            for (format, data) in &snapshot.items {
                clipboard_win::raw::set_without_clear(*format, data).map_err(|_| Outcome::Failed)?;
            }
        }
        Ok(sequence().unwrap_or(0))
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn derived_formats_are_left_to_windows() {
            use super::*;
            assert!(synthesized_or_gdi(CF_TEXT, false));
            assert!(synthesized_or_gdi(CF_BITMAP, true));
            assert!(synthesized_or_gdi(CF_DIB, true));
            assert!(!synthesized_or_gdi(CF_DIB, false));
            assert!(!synthesized_or_gdi(CF_UNICODETEXT, false));
            assert!(!synthesized_or_gdi(CF_HDROP, false));
        }
    }
}

#[cfg(not(target_os = "windows"))]
#[allow(dead_code)]
mod platform {
    use super::{Outcome, Skip, Snapshot};
    pub fn sequence() -> Option<u32> {
        None
    }
    pub fn snapshot() -> Result<Snapshot, Skip> {
        Err(Skip::Unsupported)
    }
    pub fn restore(_snapshot: &Snapshot, _expected: Option<u32>) -> Result<u32, Outcome> {
        Err(Outcome::Failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_copy_or_a_newer_dictation_always_wins() {
        assert_eq!(may_restore(3, 3, 41, Some(41)), Ok(()));
        assert_eq!(may_restore(3, 3, 41, Some(42)), Err(Outcome::Changed));
        assert_eq!(may_restore(3, 3, 41, None), Err(Outcome::Changed));
        assert_eq!(may_restore(3, 4, 41, Some(41)), Err(Outcome::Superseded));
    }

    #[test]
    fn outcomes_have_stable_codes_for_the_settings_panel() {
        assert_eq!(Outcome::Skipped(Skip::Sensitive).code(), "sensitive");
        assert_eq!(Outcome::KeptForRecovery.code(), "recovery");
        assert_eq!(Outcome::Changed.code(), "changed");
    }

    #[test]
    fn a_failed_paste_keeps_the_snapshot_for_manual_recovery_only() {
        let session = Session {
            generation: u64::MAX,
            snapshot: Some(Arc::new(Snapshot { items: Vec::new(), partial: false })),
            skip: None,
            ours: Some(1),
        };
        {
            let mut state = state();
            state.generation = u64::MAX;
        }
        assert_eq!(session.finish_failed(), Outcome::KeptForRecovery);
        assert!(status().recovery_seconds_left.is_some());
        let skipped = Session { generation: 0, snapshot: None, skip: Some(Skip::Sensitive), ours: None };
        assert_eq!(skipped.finish_failed(), Outcome::Skipped(Skip::Sensitive));
        let mut state = state();
        state.recovery = None;
        state.generation = 0;
    }
}
