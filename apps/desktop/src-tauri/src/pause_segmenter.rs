//! Pause-aware audio chunking for 16 kHz mono PCM, inspired by Hex.
//!
//! Instead of slicing long recordings blindly at 30 s (Whisper) or 35 s
//! (Cohere 2) — which can split a word in half — this finds natural pauses
//! (adaptive noise floor + quiet runs) and cuts in the middle of the pause,
//! leaving a short silence margin on both sides.

const SAMPLE_RATE: usize = 16_000;
const FRAME_SAMPLES: usize = SAMPLE_RATE / 50; // 20 ms
const SPEECH_MARGIN_DB: f32 = 12.0;
const QUIET_MARGIN_DB: f32 = 4.0;
const MINIMUM_SPEECH_DB: f32 = -55.0;
const QUIET_MINIMUM_DB: f32 = -70.0;
const LOWEST_FLOOR_DB: f32 = -90.0;
const FLOOR_RISE_DB_PER_FRAME: f32 = 0.06;

/// Short dictations (< 5 s) never need pause splitting.
const MIN_PIECE_FRAMES: usize = 5 * 50;
const PAUSE_FRAMES: usize = 650 / 20; // ~650 ms
const LONG_PIECE_FRAMES: usize = 18 * 50;
const LONG_PAUSE_FRAMES: usize = 480 / 20; // ~480 ms
/// Silence kept on each side of a cut; longer pauses are cut near their end so
/// a stretch of silence does not shorten every chunk.
const CUT_PAD_FRAMES: usize = 320 / 20;
/// Never leave a final piece shorter than this when it can be avoided: tiny
/// tails are where Whisper-style models hallucinate ("Thank you.").
const MIN_TAIL_FRAMES: usize = 50;

fn frame_rms_db(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return LOWEST_FLOOR_DB;
    }
    let sum_sq: f32 = frame.iter().map(|&s| s * s).sum();
    let rms = (sum_sq / frame.len() as f32).sqrt();
    if rms <= 1e-5 {
        LOWEST_FLOOR_DB
    } else {
        (20.0 * rms.log10()).clamp(LOWEST_FLOOR_DB, 0.0)
    }
}

/// Splits `pcm` (16 kHz mono f32) into contiguous ranges `(start, end)` whose
/// lengths stay within `max_samples`, cutting at natural pauses whenever
/// possible. If `pcm.len() <= max_samples` or `max_samples == 0`, returns the
/// single full slice untouched.
pub fn split_at_pauses(pcm: &[f32], max_samples: usize) -> Vec<(usize, usize)> {
    if pcm.is_empty() {
        return Vec::new();
    }
    if max_samples == 0 || pcm.len() <= max_samples {
        return vec![(0, pcm.len())];
    }

    if max_samples < FRAME_SAMPLES {
        // Windows smaller than one analysis frame cannot look for pauses.
        return (0..pcm.len())
            .step_by(max_samples)
            .map(|start| (start, (start + max_samples).min(pcm.len())))
            .collect();
    }

    let max_frames = max_samples / FRAME_SAMPLES;
    let total_frames = pcm.len() / FRAME_SAMPLES;

    let mut energies = Vec::with_capacity(total_frames);
    for f in 0..total_frames {
        let start = f * FRAME_SAMPLES;
        energies.push(frame_rms_db(&pcm[start..start + FRAME_SAMPLES]));
    }

    let mut floor = energies.first().copied().unwrap_or(LOWEST_FLOOR_DB);
    let mut is_quiet = Vec::with_capacity(total_frames);
    for &db in &energies {
        if db < floor {
            floor = db;
        } else {
            floor = (floor + FLOOR_RISE_DB_PER_FRAME).min(-25.0);
        }
        let speech = db >= MINIMUM_SPEECH_DB && db >= floor + SPEECH_MARGIN_DB;
        let quiet = !speech && (db <= QUIET_MINIMUM_DB || db <= floor + QUIET_MARGIN_DB);
        is_quiet.push(quiet);
    }

    let mut ranges = Vec::new();
    let mut start_frame = 0usize;

    loop {
        let start_sample = start_frame * FRAME_SAMPLES;
        // Checked in samples: the trailing partial frame counts too.
        if pcm.len() - start_sample <= max_samples {
            ranges.push((start_sample, pcm.len()));
            break;
        }

        let window_end = (start_frame + max_frames).min(total_frames);
        let min_cut = (start_frame + MIN_PIECE_FRAMES).min(window_end);
        let long_cut = (start_frame + LONG_PIECE_FRAMES).min(window_end);
        // Stop searching early enough that the next piece is not a sliver.
        let search_end = if total_frames.saturating_sub(MIN_TAIL_FRAMES) > min_cut {
            window_end.min(total_frames - MIN_TAIL_FRAMES)
        } else {
            window_end
        };

        // Prefer the latest natural pause inside [min_cut, search_end] so chunks
        // stay close to the model window while never splitting a word mid-utterance.
        let mut best_cut: Option<usize> = None;
        let mut quiet_run = 0usize;
        for f in min_cut..search_end {
            if is_quiet[f] {
                quiet_run += 1;
                let needed = if f >= long_cut {
                    LONG_PAUSE_FRAMES
                } else {
                    PAUSE_FRAMES
                };
                if quiet_run >= needed {
                    // Keep silence on both sides of the cut.
                    best_cut = Some(f + 1 - (quiet_run / 2).min(CUT_PAD_FRAMES));
                }
            } else {
                quiet_run = 0;
            }
        }

        // If no long pause existed, fall back to the quietest frame in the last
        // 30% of the window rather than cutting blindly on a loud consonant.
        let cut_frame = best_cut.unwrap_or_else(|| {
            let search_start = (start_frame + (max_frames * 7 / 10)).min(search_end);
            let mut quietest_frame = search_end;
            let mut lowest_db = f32::INFINITY;
            for f in search_start..search_end {
                if energies[f] < lowest_db {
                    lowest_db = energies[f];
                    quietest_frame = f;
                }
            }
            quietest_frame
        });
        let cut_frame = cut_frame.clamp(start_frame + 1, window_end.max(start_frame + 1));

        ranges.push((start_sample, cut_frame * FRAME_SAMPLES));
        start_frame = cut_frame;
    }

    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_audio_stays_single_chunk() {
        let pcm = vec![0.1f32; 16_000 * 4];
        assert_eq!(split_at_pauses(&pcm, 16_000 * 30), vec![(0, pcm.len())]);
    }

    #[test]
    fn long_audio_cuts_inside_natural_pause_and_respects_max_samples() {
        let max_samples = 16_000 * 15; // 15 s window
        // 10 s speech, 1 s silence (at 10..11 s), 10 s speech -> total 21 s
        let mut pcm = Vec::with_capacity(16_000 * 21);
        for i in 0..(16_000 * 10) {
            pcm.push((i as f32 * 0.08).sin() * 0.35);
        }
        pcm.resize(pcm.len() + 16_000, 0.0);
        for i in 0..(16_000 * 10) {
            pcm.push((i as f32 * 0.08).sin() * 0.35);
        }

        let ranges = split_at_pauses(&pcm, max_samples);
        assert_eq!(ranges.len(), 2);
        let (s0, e0) = ranges[0];
        let (s1, e1) = ranges[1];
        assert_eq!(s0, 0);
        assert_eq!(e0, s1);
        assert_eq!(e1, pcm.len());
        assert!(e0 - s0 <= max_samples);
        assert!(e1 - s1 <= max_samples);
        // Cut should land right inside the 10..11 s silence gap.
        assert!(
            e0 >= 16_000 * 10 && e0 <= 16_000 * 11,
            "expected cut in pause [160000..176000], got {e0}"
        );
    }

    #[test]
    fn continuous_speech_without_long_pauses_still_splits_within_bounds() {
        let max_samples = 16_000 * 10;
        let pcm: Vec<f32> = (0..(16_000 * 25))
            .map(|i| (i as f32 * 0.05).sin() * 0.25)
            .collect();
        let ranges = split_at_pauses(&pcm, max_samples);
        assert!(ranges.len() >= 3);
        let mut prev_end = 0;
        for (start, end) in ranges {
            assert_eq!(start, prev_end);
            assert!(end > start);
            assert!(end - start <= max_samples);
            prev_end = end;
        }
        assert_eq!(prev_end, pcm.len());
    }

    fn assert_tiles(ranges: &[(usize, usize)], len: usize, max_samples: usize) {
        let mut prev_end = 0;
        for &(start, end) in ranges {
            assert_eq!(start, prev_end, "{ranges:?}");
            assert!(end > start, "{ranges:?}");
            assert!(end - start <= max_samples, "{ranges:?} exceeds {max_samples}");
            prev_end = end;
        }
        assert_eq!(prev_end, len);
    }

    #[test]
    fn trailing_partial_frame_never_overflows_the_window() {
        let max_samples = 16_000 * 30;
        // Exactly one window of frames plus a partial frame of 100 samples.
        let pcm: Vec<f32> = (0..max_samples + 100)
            .map(|i| (i as f32 * 0.05).sin() * 0.25)
            .collect();
        let ranges = split_at_pauses(&pcm, max_samples);
        assert_tiles(&ranges, pcm.len(), max_samples);
        // Window not aligned to frames: still within bounds.
        let odd = 16_000 * 10 + 7;
        let pcm: Vec<f32> = (0..16_000 * 25 + 13).map(|i| (i as f32 * 0.05).sin() * 0.25).collect();
        assert_tiles(&split_at_pauses(&pcm, odd), pcm.len(), odd);
    }

    #[test]
    fn continuous_silence_cuts_near_the_window_end() {
        let max_samples = 16_000 * 30;
        let pcm = vec![0.0f32; 16_000 * 61];
        let ranges = split_at_pauses(&pcm, max_samples);
        assert_tiles(&ranges, pcm.len(), max_samples);
        assert_eq!(ranges.len(), 3, "{ranges:?}");
        assert!(ranges[0].1 >= 16_000 * 29, "first cut too early: {ranges:?}");
    }

    #[test]
    fn no_sliver_is_left_at_the_end() {
        let max_samples = 16_000 * 10;
        // Speech with a 0.5 s pause at 9.3 s and 0.5 s of speech after it: cutting
        // there would leave a sliver, so the earlier pause at 4 s is used instead.
        let speech = |secs_x10: usize| (0..16_000 * secs_x10 / 10).map(|i| (i as f32 * 0.08).sin() * 0.35);
        let mut pcm: Vec<f32> = speech(40).collect();
        pcm.resize(pcm.len() + 16_000, 0.0); // pause at 4..5 s
        pcm.extend(speech(43));
        pcm.resize(pcm.len() + 8_000, 0.0); // pause at 9.3..9.8 s
        pcm.extend(speech(5));
        let ranges = split_at_pauses(&pcm, max_samples);
        assert_tiles(&ranges, pcm.len(), max_samples);
        let tail = ranges.last().map(|(s, e)| e - s).unwrap();
        assert!(tail >= 16_000, "tail of {tail} samples: {ranges:?}");
    }

    #[test]
    fn windows_smaller_than_a_frame_still_tile_the_audio() {
        let pcm = vec![0.1f32; 1_000];
        let ranges = split_at_pauses(&pcm, 300);
        assert_tiles(&ranges, pcm.len(), 300);
        assert_eq!(ranges.len(), 4);
    }
}
