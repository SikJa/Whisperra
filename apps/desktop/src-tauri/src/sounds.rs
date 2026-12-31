use crate::storage::Settings;
#[cfg(target_os = "windows")]
use windows::{
    core::PCWSTR,
    Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC},
};
pub fn play(settings: &Settings, stop: bool) {
    if !settings.sounds {
        return;
    }
    let volume = settings.sound_volume.clamp(0.0, 1.0);
    if volume <= 0.001 {
        return;
    }
    macro_rules! pair {
        ($name:literal) => {
            if stop {
                include_bytes!(concat!("../../public/sound-lab/", $name, "-stop.wav")).as_slice()
            } else {
                include_bytes!(concat!("../../public/sound-lab/", $name, "-start.wav")).as_slice()
            }
        };
    }
    let data: &'static [u8] = match settings.sound_theme.as_str() {
        "pop" => pair!("pop"),
        "marimba" => pair!("marimba"),
        "gota" => pair!("gota"),
        "madera" => pair!("madera"),
        "seda" => pair!("seda"),
        "pulso" => pair!("pulso"),
        "orbita" => pair!("orbita"),
        "tecla" => pair!("tecla"),
        "destello" => pair!("destello"),
        _ => pair!("cristal"),
    };
    // Play synchronously on a background thread: SND_MEMORY must not be combined
    // with SND_ASYNC, and WAV decoding/caching happens off the dictation start path.
    let _ = std::thread::Builder::new()
        .name("whispera-sound".into())
        .spawn(move || unsafe {
            let Ok(data) = cached_quiet_wav(data, volume) else {
                return;
            };
            #[cfg(target_os = "windows")]
            let _ = PlaySoundW(
                PCWSTR(data.as_ptr().cast()),
                None,
                SND_MEMORY | SND_SYNC | SND_NODEFAULT,
            );
            #[cfg(target_os = "linux")]
            if let Err(error) = play_wav(&data) {
                eprintln!("Whispera: no se pudo reproducir el sonido: {error}");
            }
            #[cfg(target_os = "macos")]
            {
                unsafe extern "C" {
                    fn whispera_sound_play(bytes: *const u8, length: usize) -> i32;
                }
                if whispera_sound_play(data.as_ptr(), data.len()) != 0 {
                    eprintln!("Whispera: macOS no pudo reproducir el sonido seleccionado");
                }
            }
        });
}
#[cfg(target_os = "linux")]
fn play_wav(wav: &[u8]) -> Result<(), String> {
    use std::{io::Write, process::{Command, Stdio}};
    let mut reader = hound::WavReader::new(wav).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    let samples = reader.samples::<i16>().collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
    let mut player = Command::new("pacat")
        .args(["--playback", "--raw", "--format=s16le", "--latency-msec=30", &format!("--rate={}", spec.sample_rate), &format!("--channels={}", spec.channels)])
        .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| e.to_string())?;
    if let Some(mut input) = player.stdin.take() {
        let _ = input.write_all(&samples.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<_>>());
    }
    player.wait().map(|_| ()).map_err(|e| e.to_string())
}
/// Decodes and scales each embedded WAV per volume step instead of on every dictation.
fn cached_quiet_wav(data: &'static [u8], volume: f64) -> Result<std::sync::Arc<Vec<u8>>, String> {
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex, OnceLock},
    };
    static CACHE: OnceLock<Mutex<HashMap<(usize, u8), Arc<Vec<u8>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let step = (volume.clamp(0.0, 1.0) * 100.0).round() as u8;
    let key = (data.as_ptr() as usize, step);
    if let Ok(map) = cache.lock() {
        if let Some(wav) = map.get(&key) {
            return Ok(Arc::clone(wav));
        }
    }
    let wav = Arc::new(quiet_wav(data, f64::from(step) / 100.0)?);
    if let Ok(mut map) = cache.lock() {
        if map.len() >= 64 {
            map.clear();
        }
        map.insert(key, Arc::clone(&wav));
    }
    Ok(wav)
}
fn quiet_wav(data: &[u8], volume: f64) -> Result<Vec<u8>, String> {
    let gain = volume.clamp(0.0, 1.0) * 0.65;
    let mut reader =
        hound::WavReader::new(std::io::Cursor::new(data)).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    let mut output = std::io::Cursor::new(Vec::with_capacity(data.len()));
    {
        let mut writer = hound::WavWriter::new(
            &mut output,
            hound::WavSpec {
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
                ..spec
            },
        )
        .map_err(|e| e.to_string())?;
        if spec.sample_format == hound::SampleFormat::Float {
            for sample in reader.samples::<f32>() {
                let s = sample.map_err(|e| e.to_string())? as f64;
                writer
                    .write_sample((s.clamp(-1., 1.) * gain * 32767.) as i16)
                    .map_err(|e| e.to_string())?;
            }
        } else {
            let max = 2f64.powi(spec.bits_per_sample as i32 - 1);
            for sample in reader.samples::<i32>() {
                let s = sample.map_err(|e| e.to_string())? as f64 / max;
                writer
                    .write_sample((s.clamp(-1., 1.) * gain * 32767.) as i16)
                    .map_err(|e| e.to_string())?;
            }
        }
        writer.finalize().map_err(|e| e.to_string())?;
    }
    Ok(output.into_inner())
}
#[cfg(test)]
mod tests {
    #[test]
    fn selected_sound_is_decodable_at_preview_volume() {
        for data in [
            include_bytes!("../../public/sound-lab/cristal-start.wav").as_slice(),
            include_bytes!("../../public/sound-lab/pop-start.wav").as_slice(),
        ] {
            let wav = super::quiet_wav(data, 0.7).unwrap();
            assert!(
                hound::WavReader::new(std::io::Cursor::new(wav))
                    .unwrap()
                    .duration()
                    > 0
            );
        }
    }

    #[test]
    fn sound_volume_scales_amplitude_cleanly() {
        let data = include_bytes!("../../public/sound-lab/cristal-start.wav").as_slice();
        let peak = |vol: f64| -> i32 {
            let wav = super::quiet_wav(data, vol).unwrap();
            hound::WavReader::new(std::io::Cursor::new(wav))
                .unwrap()
                .samples::<i16>()
                .filter_map(Result::ok)
                .map(|s| i32::from(s).abs())
                .max()
                .unwrap_or(0)
        };
        assert_eq!(peak(0.0), 0);
        assert!(peak(1.0) > peak(0.3));
    }
}
