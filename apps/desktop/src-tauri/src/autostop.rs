//! Adaptive silence auto-stop for hands-free dictation, inspired by Lightsper.
//!
//! Pure state machine: takes normalized audio level readings (`0.0..=1.0`,
//! mapped logarithmically over a 44 dB range via `level_from_peak`) and the
//! elapsed duration since the previous reading.
//!
//! Silence alone never ends a dictation: the speaker must first produce at
//! least `ARM_SPEECH_SECS` of speech above the adaptive noise floor, so thinking
//! before speaking never aborts the take.

const SPEECH_MARGIN: f32 = 0.12;
const FLOOR_RISE_PER_SEC: f32 = 0.02;
const FLOOR_MAX: f32 = 0.5;
const ARM_SPEECH_SECS: f64 = 0.4;
const ARM_DRAIN_PER_SEC: f64 = 0.25;

/// Converts linear peak amplitude `[0.0, 1.0]` into a perceptual `[0.0, 1.0]`
/// scale spanning `-50 dBFS` to `-6 dBFS` (44 dB dynamic range).
pub fn level_from_peak(peak: f32) -> f32 {
    if !peak.is_finite() || peak <= 1e-6 {
        return 0.0;
    }
    let db = 20.0 * peak.log10();
    ((db + 50.0) / 44.0).clamp(0.0, 1.0)
}

#[derive(Debug, Clone)]
pub struct AutoStop {
    secs: f64,
    floor: Option<f32>,
    speech_secs: f64,
    quiet_secs: f64,
    done: bool,
}

impl AutoStop {
    /// Creates a detector that fires after `secs` seconds of silence following
    /// real speech. Values `<= 0.0` disable auto-stop completely.
    pub fn new(secs: f64) -> Self {
        Self {
            secs: if secs.is_finite() && secs > 0.0 {
                secs
            } else {
                0.0
            },
            floor: None,
            speech_secs: 0.0,
            quiet_secs: 0.0,
            done: false,
        }
    }

    pub fn enabled(&self) -> bool {
        self.secs > 0.0
    }

    /// Clears the running silence count (the take was paused); speech already
    /// heard keeps the detector armed.
    pub fn pause(&mut self) {
        self.quiet_secs = 0.0;
    }

    /// Feeds one linear peak reading from `audio::RecordingState::level` and
    /// elapsed seconds `dt`. Returns `true` once when the silence threshold is met.
    pub fn push_peak(&mut self, linear_peak: f32, dt: f64) -> bool {
        self.push_level(level_from_peak(linear_peak), dt)
    }

    /// Feeds one perceptual `[0.0, 1.0]` level reading and elapsed seconds `dt`.
    pub fn push_level(&mut self, level: f32, dt: f64) -> bool {
        if self.done || self.secs <= 0.0 || !dt.is_finite() || dt <= 0.0 {
            return self.done;
        }
        let level = if level.is_finite() {
            level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let floor = match self.floor {
            None => {
                self.floor = Some(level.min(FLOOR_MAX));
                level.min(FLOOR_MAX)
            }
            Some(prev) => {
                let next = if level < prev {
                    level
                } else {
                    (prev + (FLOOR_RISE_PER_SEC as f64 * dt) as f32).min(FLOOR_MAX)
                };
                self.floor = Some(next);
                next
            }
        };

        let speaking = level >= floor + SPEECH_MARGIN;
        if speaking {
            self.speech_secs = (self.speech_secs + dt).min(ARM_SPEECH_SECS * 2.0);
            self.quiet_secs = 0.0;
        } else if self.speech_secs >= ARM_SPEECH_SECS {
            self.quiet_secs += dt;
            if self.quiet_secs >= self.secs {
                self.done = true;
            }
        } else {
            self.speech_secs = (self.speech_secs - ARM_DRAIN_PER_SEC * dt).max(0.0);
        }
        self.done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_alone_never_triggers_autostop() {
        let mut detector = AutoStop::new(1.5);
        for _ in 0..200 {
            assert!(!detector.push_peak(0.005, 0.05));
        }
    }

    #[test]
    fn brief_click_does_not_arm_autostop() {
        let mut detector = AutoStop::new(1.0);
        assert!(!detector.push_peak(0.005, 0.1));
        assert!(!detector.push_peak(0.4, 0.1)); // single 100 ms bump < 400 ms arm threshold
        for _ in 0..100 {
            assert!(!detector.push_peak(0.005, 0.05));
        }
    }

    #[test]
    fn speech_followed_by_configured_silence_triggers_once() {
        let mut detector = AutoStop::new(1.5);
        // Establish quiet room floor (~-45 dBFS).
        for _ in 0..4 {
            assert!(!detector.push_peak(0.005, 0.05));
        }
        // Speak for 0.6 s.
        for _ in 0..12 {
            assert!(!detector.push_peak(0.25, 0.05));
        }
        // 1.0 s of silence: not yet.
        for _ in 0..20 {
            assert!(!detector.push_peak(0.005, 0.05));
        }
        // Another 0.6 s of silence crosses 1.5 s threshold.
        let mut fired = false;
        for _ in 0..12 {
            if detector.push_peak(0.005, 0.05) {
                fired = true;
                break;
            }
        }
        assert!(fired);
    }

    #[test]
    fn pausing_restarts_the_silence_count() {
        let mut detector = AutoStop::new(1.0);
        for _ in 0..4 {
            detector.push_peak(0.005, 0.05);
        }
        for _ in 0..12 {
            detector.push_peak(0.25, 0.05);
        }
        // 0.9 s of silence, then a pause/resume: 0.2 s more must not fire.
        for _ in 0..18 {
            assert!(!detector.push_peak(0.005, 0.05));
        }
        detector.pause();
        for _ in 0..4 {
            assert!(!detector.push_peak(0.005, 0.05));
        }
        // A full second after resuming does.
        assert!((0..30).any(|_| detector.push_peak(0.005, 0.05)));
    }

    #[test]
    fn non_finite_or_zero_dt_readings_are_ignored() {
        let mut detector = AutoStop::new(0.5);
        for _ in 0..12 {
            detector.push_peak(0.3, 0.05);
        }
        assert!(!detector.push_peak(0.0, f64::NAN));
        assert!(!detector.push_peak(0.0, 0.0));
        assert!(!detector.push_peak(f32::NAN, 0.05));
    }

    #[test]
    fn disabled_when_seconds_is_zero() {
        let mut detector = AutoStop::new(0.0);
        assert!(!detector.enabled());
        for _ in 0..20 {
            assert!(!detector.push_peak(0.4, 0.05));
        }
        for _ in 0..100 {
            assert!(!detector.push_peak(0.0, 0.05));
        }
    }
}
