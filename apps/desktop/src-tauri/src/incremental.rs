//! Durable background transcription with conservative full-audio fallback.
use crate::{
    audio, groq,
    storage::{Rule, Settings},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

const SECONDS: u64 = 60;
const CONTEXT: u64 = 1;

#[derive(Serialize, Deserialize)]
pub struct Plan {
    version: u32,
    pub settings: Settings,
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Window {
    start: u64,
    end: u64,
    from: u64,
    to: u64,
}

#[derive(Serialize, Deserialize)]
struct Cached {
    window: Window,
    text: String,
    elapsed_ms: u128,
    #[serde(default)]
    alignment: Option<serde_json::Value>,
}

pub struct Live {
    pub stop: Arc<AtomicBool>,
    pub wake: Arc<tokio::sync::Notify>,
    pub done: Arc<AtomicBool>,
    pub task: tauri::async_runtime::JoinHandle<Result<(), String>>,
}

pub fn enabled(dir: &Path) -> bool {
    dir.join("incremental-plan.json").exists()
}

pub fn prepare(dir: &Path, settings: Settings, rules: Vec<Rule>) -> Result<(), String> {
    atomic_json(
        &dir.join("incremental-plan.json"),
        &Plan {
            version: 2,
            settings,
            rules,
        },
    )
}

fn plan(dir: &Path) -> Result<Plan, String> {
    let p: Plan = serde_json::from_slice(
        &fs::read(dir.join("incremental-plan.json")).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    if ![1, 2].contains(&p.version) {
        return Err("Version de segmentos no admitida".into());
    }
    Ok(p)
}

fn atomic_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let mut file = File::create(&tmp).map_err(|e| e.to_string())?;
    file.write_all(&serde_json::to_vec(value).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

// Atomic temp-file write + rename without a blocking sync_all() disk barrier on
// the hot dictation return path; the transcript is durably persisted asynchronously.
fn atomic_json_fast(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let mut file = File::create(&tmp).map_err(|e| e.to_string())?;
    file.write_all(&serde_json::to_vec(value).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn window(index: u64, samples: u64, rate: u32, finalizing: bool) -> Option<Window> {
    if rate == 0 {
        return None;
    }
    let span = SECONDS * u64::from(rate);
    let pad = CONTEXT * u64::from(rate);
    let start = index.checked_mul(span)?;
    if start >= samples {
        return None;
    }
    let end = start.checked_add(span)?;
    if !finalizing && samples < end + pad {
        return None;
    }
    Some(Window {
        start,
        end: end.min(samples),
        from: start.saturating_sub(pad),
        to: (end + pad).min(samples),
    })
}

fn sample_rate(dir: &Path) -> Result<u32, String> {
    let m: audio::Manifest =
        serde_json::from_slice(&fs::read(dir.join("session.json")).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    if m.sample_rate == 0 || m.sample_rate > 192_000 {
        return Err("Frecuencia de audio no admitida".into());
    }
    Ok(m.sample_rate)
}

fn sample_count(dir: &Path) -> Result<u64, String> {
    Ok(fs::metadata(dir.join("audio.pcm")).map_err(|e| e.to_string())?.len() / 2)
}

fn info(dir: &Path) -> Result<(u64, u32), String> {
    let rate = sample_rate(dir)?;
    Ok((sample_count(dir)?, rate))
}

fn wav(dir: &Path, index: u64, w: &Window, rate: u32) -> Result<PathBuf, String> {
    let path = dir.join(format!("live-{index:04}.wav"));
    let mut input = File::open(dir.join("audio.pcm")).map_err(|e| e.to_string())?;
    input
        .seek(SeekFrom::Start(w.from * 2))
        .map_err(|e| e.to_string())?;
    let mut bytes = vec![0; ((w.to - w.from) * 2) as usize];
    input.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    let mut writer = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 1,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .map_err(|e| e.to_string())?;
    for pair in bytes.chunks_exact(2) {
        writer
            .write_sample(i16::from_le_bytes([pair[0], pair[1]]))
            .map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())?;
    Ok(path)
}

// Assign each word to one core interval; the context is never pasted twice.
// Silence compression is deliberately disabled here to preserve timestamp coordinates.
fn owned_text(json: &serde_json::Value, w: &Window, rate: u32) -> Result<String, String> {
    let words = json
        .get("words")
        .and_then(|v| v.as_array())
        .ok_or("Groq no devolvio tiempos de palabras; reintenta el audio guardado")?;
    // Word timestamps carry no punctuation; the segment text does. When both
    // tokenize to the same words, keep the punctuated spelling of each word.
    let segment_text: String = json
        .get("segments")
        .and_then(|v| v.as_array())
        .map(|segments| segments.iter().filter_map(|s| s["text"].as_str()).collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let punctuated: Vec<&str> = segment_text.split_whitespace().collect();
    let aligned = punctuated.len() == words.len()
        && punctuated.iter().zip(words).all(|(token, word)| {
            groq::letters(token) == groq::letters(word["word"].as_str().unwrap_or(""))
        });
    let mut owned = vec![];
    for (index, word) in words.iter().enumerate() {
        let start = word["start"].as_f64().ok_or("Tiempo de palabra invalido")?;
        let end = word["end"].as_f64().ok_or("Tiempo de palabra invalido")?;
        if !start.is_finite() || !end.is_finite() || start < 0. || end < start {
            return Err("Tiempo de palabra invalido".into());
        }
        let midpoint = w.from as f64 + (start + end) * 0.5 * f64::from(rate);
        let word_start = w.from as f64 + start * f64::from(rate);
        // In the last window the model may round the final word past the audio
        // duration; keep it when it starts inside even if its midpoint overshoots.
        let final_window = w.to == w.end;
        let owned_by_window = midpoint >= w.start as f64
            && (midpoint < w.end as f64 || (final_window && word_start < w.end as f64));
        if owned_by_window {
            let plain = word["word"].as_str().ok_or("Palabra invalida")?.trim();
            owned.push(if aligned { punctuated[index] } else { plain });
        }
    }
    if words.is_empty() && json["text"].as_str().is_some_and(|s| !s.trim().is_empty()) {
        return Err("Respuesta sin tiempos; texto conservado pendiente de reintento".into());
    }
    Ok(owned.join(" "))
}

async fn part(
    dir: &Path,
    index: u64,
    w: Window,
    rate: u32,
    p: &Plan,
    stop: &AtomicBool,
    wake: &tokio::sync::Notify,
) -> Result<String, String> {
    let cache = dir.join(format!("live-{index:04}.json"));
    if cache.exists() {
        let c: Cached = serde_json::from_slice(&fs::read(&cache).map_err(|e| e.to_string())?)
            .map_err(|_| "Cache de segmento invalida".to_string())?;
        // At stop, the right context can be longer than at the original snapshot,
        // but the owned core must remain exactly identical.
        if c.window.start != w.start || c.window.end != w.end || c.window.from != w.from {
            return Err("Segmento guardado incompatible".into());
        }
        return Ok(c.text);
    }
    let dir_copy = dir.to_path_buf();
    let copy = w.clone();
    let path = tauri::async_runtime::spawn_blocking(move || wav(&dir_copy, index, &copy, rate))
        .await
        .map_err(|e| e.to_string())??;
    let began = Instant::now();
    let mut last = String::new();
    let mut upload = groq::Upload::new(&path);
    for attempt in 0..3 {
        if stop.load(Ordering::SeqCst) {
            return Err("Envio anticipado detenido".into());
        }
        match upload.request(&p.settings, &p.rules, true).await {
            Ok(json) => {
                let text = owned_text(&json, &w, rate).map_err(|e| format!("Alineacion: {e}"))?;
                atomic_json(
                    &cache,
                    &Cached {
                        window: w,
                        text: text.clone(),
                        elapsed_ms: began.elapsed().as_millis(),
                        alignment: json.get("words").cloned(),
                    },
                )?;
                return Ok(text);
            }
            Err(e) => {
                // Do not repeatedly submit invalid credentials/files. A 429 is left
                // for explicit retry rather than guessing the provider's reset time.
                let retry = e.contains("conectar") || e.contains("HTTP 5");
                last = e;
                if !retry || attempt == 2 {
                    break;
                }
                if wait_or_stop(stop,wake,Duration::from_secs(2 << attempt)).await { break; }
            }
        }
    }
    Err(last)
}

async fn wait_or_stop(stop:&AtomicBool,wake:&tokio::sync::Notify,duration:Duration)->bool {
    if stop.load(Ordering::SeqCst) {return true;}
    tokio::select! { _=wake.notified()=>{}, _=tokio::time::sleep(duration)=>{} }
    stop.load(Ordering::SeqCst)
}
#[cfg(test)]
pub async fn run(dir: PathBuf, stop: Arc<AtomicBool>) -> Result<(), String> {
    run_notified(dir,stop,Arc::new(tokio::sync::Notify::new())).await
}
pub async fn run_notified(dir: PathBuf, stop: Arc<AtomicBool>, wake:Arc<tokio::sync::Notify>) -> Result<(), String> {
    let p = plan(&dir)?;
    if stop.load(Ordering::SeqCst) { return Ok(()); }
    // Format metadata is immutable for this worker; only the durable PCM grows.
    let rate = sample_rate(&dir)?;
    let mut index = 0;
    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let samples = sample_count(&dir)?;
        if let Some(w) = window(index, samples, rate, false) {
            part(&dir, index, w, rate, &p, &stop,&wake).await?;
            index += 1;
        } else {
            wait_or_stop(&stop,&wake,Duration::from_millis(200)).await;
        }
    }
}

pub async fn finish(dir: &Path) -> Result<String, String> {
    let p = plan(dir)?;
    if dir.join("full-audio-fallback.json").exists() {
        return original(dir, &p).await;
    }
    let (samples, rate) = info(dir)?;
    if p.version >= 2 && samples < (SECONDS + CONTEXT) * u64::from(rate) {
        return original(dir, &p).await;
    }
    match finish_parts(dir, &p).await {
        Ok(text) => Ok(text),
        Err(e) if fallback_eligible(&e) => {
            atomic_json(
                &dir.join("full-audio-fallback.json"),
                &serde_json::json!({"reason":e}),
            )?;
            original(dir, &p).await
        }
        Err(e) => Err(e),
    }
}

fn fallback_eligible(error: &str) -> bool {
    error.starts_with("Alineacion:")
        || error == "Cache de segmento invalida"
        || error == "Segmento guardado incompatible"
}

// Compare the nearest word on each side of the cut, using both independent
// recognitions. Disagreement includes timestamp drift: never delete text by guess.
fn signature(c: &Cached, cut: u64, rate: u32) -> Result<(Option<String>, Option<String>), String> {
    let words = c
        .alignment
        .as_ref()
        .and_then(|v| v.as_array())
        .ok_or("Alineacion: faltan tiempos guardados")?;
    let mut before = None;
    let mut after = None;
    for word in words {
        let start = word["start"]
            .as_f64()
            .ok_or("Alineacion: tiempo invalido")?;
        let end = word["end"].as_f64().ok_or("Alineacion: tiempo invalido")?;
        let mid = c.window.from as f64 + (start + end) * 0.5 * f64::from(rate);
        if (mid - cut as f64).abs() > 0.8 * f64::from(rate) {
            continue;
        }
        let token: String = word["word"]
            .as_str()
            .ok_or("Alineacion: palabra invalida")?
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        if token.is_empty() {
            continue;
        }
        if mid < cut as f64 {
            before = Some(token);
        } else if after.is_none() {
            after = Some(token);
        }
    }
    Ok((before, after))
}

fn validate_join(left: &Cached, right: &Cached, rate: u32) -> Result<(), String> {
    if signature(left, right.window.start, rate)? != signature(right, right.window.start, rate)? {
        return Err("Alineacion: union ambigua; usando audio completo".into());
    }
    Ok(())
}

async fn original(dir: &Path, p: &Plan) -> Result<String, String> {
    let root = dir.to_path_buf();
    let trim = p.settings.trim_silence;
    let parts = tauri::async_runtime::spawn_blocking(move || {
        audio::materialize_memory(&root, 16_000_000, trim)
    })
    .await
    .map_err(|e| e.to_string())??;
    crate::trace::mark("audio en memoria");
    let mut texts = vec![];
    for (index, part) in parts.into_iter().enumerate() {
        let cache = dir.join(format!("full-{index:04}.json"));
        let text: String = if cache.exists() {
            serde_json::from_slice(&fs::read(&cache).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?
        } else {
            let text = match part {
                Some(wav) => groq::transcribe_raw_wav_bytes(wav, &p.settings, &p.rules).await?,
                None => String::new(),
            };
            atomic_json_fast(&cache, &text)?;
            text
        };
        texts.push(text);
    }
    Ok(groq::corrections(&texts.join("\n\n"), &p.rules))
}

async fn finish_parts(dir: &Path, p: &Plan) -> Result<String, String> {
    let (samples, rate) = info(dir)?;
    if samples == 0 {
        return Err("Audio vacio".into());
    }
    let mut texts = vec![];
    let mut index = 0;
    let stop = AtomicBool::new(false);
    let wake = tokio::sync::Notify::new();
    let mut previous = None;
    while let Some(w) = window(index, samples, rate, true) {
        texts.push(part(dir, index, w, rate, &p, &stop,&wake).await?);
        if p.version >= 2 {
            let c: Cached = serde_json::from_slice(
                &fs::read(dir.join(format!("live-{index:04}.json"))).map_err(|e| e.to_string())?,
            )
            .map_err(|_| "Cache de segmento invalida")?;
            if let Some(left) = previous.as_ref() {
                validate_join(left, &c, rate)?;
            }
            previous = Some(c);
        }
        index += 1;
    }
    Ok(groq::corrections(&texts.join(" "), &p.rules))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn performance_live_session_metadata_is_loaded_once() {
        let dir = std::env::temp_dir().join(format!("whispera-metadata-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        prepare(&dir, Settings::default(), vec![]).unwrap();
        let manifest = br#"{"id":"synthetic","sample_rate":48000,"created_at":"synthetic"}"#;
        fs::write(dir.join("session.json"), manifest).unwrap();
        fs::write(dir.join("audio.pcm"), [0u8; 2]).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let wake = Arc::new(tokio::sync::Notify::new());
        let kept_running = tauri::async_runtime::block_on(async {
            let work = run_notified(dir.clone(), stop.clone(), wake.clone());
            tokio::pin!(work);
            tokio::select! {
                biased;
                result = &mut work => panic!("Worker finished before setup: {result:?}"),
                _ = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
            // The session format is immutable; only audio.pcm grows while active.
            fs::remove_file(dir.join("session.json")).unwrap();
            wake.notify_one();
            let pending = tokio::time::timeout(Duration::from_millis(250), &mut work).await.is_err();
            stop.store(true, Ordering::SeqCst);
            wake.notify_one();
            if pending { work.await.unwrap(); }
            pending
        });
        fs::remove_dir_all(dir).unwrap();
        assert!(kept_running, "The live worker reread immutable metadata during polling");
    }
    #[test]
    #[ignore = "Synthetic-only real Groq boundary regression; no microphone, personal recordings or clipboard"]
    fn synthetic_spoken_thanks_crossing_minute_is_preserved_once() {
        let fixtures=PathBuf::from(std::env::var_os("WHISPERA_THANKS_FIXTURES").expect("Synthetic fixtures"));
        let manifest:serde_json::Value=serde_json::from_slice(&fs::read(fixtures.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["syntheticOnly"],true);
        crate::upload_tail::BENCHMARK_BYPASS.store(std::env::var("WHISPERA_THANKS_BASELINE").as_deref()==Ok("1"),Ordering::SeqCst);
        crate::lossless_upload::configure(Path::new(env!("CARGO_MANIFEST_DIR")).join(if cfg!(windows){"../node_modules/ffmpeg-static/ffmpeg.exe"}else{"../node_modules/ffmpeg-static/ffmpeg"}));
        let mut report=vec![];
        for file in ["boundary65.wav","boundary65-quiet.wav"] {
            let mut wave=hound::WavReader::open(fixtures.join(file)).unwrap();let rate=wave.spec().sample_rate;
            assert_eq!(wave.spec().channels,1);assert_eq!(wave.spec().bits_per_sample,16);
            let pcm:Vec<u8>=wave.samples::<i16>().map(Result::unwrap).flat_map(i16::to_le_bytes).collect();
            assert_eq!(pcm.len() as u64,65*u64::from(rate)*2);
            let root=std::env::temp_dir().join(format!("whispera-boundary-{}",uuid::Uuid::new_v4()));fs::create_dir(&root).unwrap();
            atomic_json(&root.join("session.json"),&audio::Manifest{id:"synthetic".into(),sample_rate:rate,created_at:"synthetic".into()}).unwrap();
            fs::write(root.join("audio.pcm"),&pcm).unwrap();prepare(&root,Settings::default(),vec![]).unwrap();
            let text=tauri::async_runtime::block_on(finish(&root)).unwrap();
            report.push(serde_json::json!({"file":file,"text":text,"fallback":root.join("full-audio-fallback.json").exists()}));
            fs::write(std::env::var_os("WHISPERA_BOUNDARY_RESULTS").expect("Results"),serde_json::to_vec_pretty(&report).unwrap()).unwrap();
            let thanks=text.split_whitespace().filter(|word|word.chars().filter(|c|c.is_alphanumeric()).collect::<String>().to_lowercase()=="gracias").count();
            assert_eq!(thanks,1,"The real word at the minute boundary must remain once: {file}");
            assert!(text.to_lowercase().contains("seguimos"),"Final words missing: {file}");
            // Word timestamps at a spoken boundary can disagree even before tail
            // preparation. The existing full-audio fallback must preserve the word;
            // compare its frequency with the explicit baseline in the saved report.
            assert_eq!(fs::read(root.join("audio.pcm")).unwrap(),pcm);
            assert_eq!(tauri::async_runtime::block_on(finish(&root)).unwrap(),text);
            fs::remove_dir_all(root).unwrap();
        }
    }
    #[test]
    #[ignore = "65-second paced synthetic PCM; real Groq, no microphone or personal recordings"]
    fn synthetic_long_dictation_preserves_completed_chunks_and_final_tail() {
        let fixture=PathBuf::from(std::env::var_os("WHISPERA_TIMING_FIXTURES").expect("Synthetic fixtures"));let reference:serde_json::Value=serde_json::from_slice(&fs::read(fixture.join("reference.json")).unwrap()).unwrap();assert_eq!(reference["syntheticOnly"],true);
        let mut wave=hound::WavReader::open(fixture.join("synthetic-20s.wav")).unwrap();let rate=wave.spec().sample_rate;let base:Vec<i16>=wave.samples().map(Result::unwrap).collect();
        let samples:Vec<i16>=base.iter().copied().cycle().take(rate as usize*65).collect();let pcm:Vec<u8>=samples.iter().flat_map(|sample|sample.to_le_bytes()).collect();
        crate::lossless_upload::configure(Path::new(env!("CARGO_MANIFEST_DIR")).join(if cfg!(windows){"../node_modules/ffmpeg-static/ffmpeg.exe"}else{"../node_modules/ffmpeg-static/ffmpeg"}));
        let root=std::env::temp_dir().join(format!("whispera-long-timing-{}",uuid::Uuid::new_v4()));fs::create_dir(&root).unwrap();fs::write(root.join("session.json"),serde_json::to_vec(&audio::Manifest{id:"synthetic".into(),sample_rate:rate,created_at:"synthetic".into()}).unwrap()).unwrap();fs::write(root.join("audio.pcm"),[]).unwrap();let mut settings=Settings::default();settings.language="es".into();prepare(&root,settings,vec![]).unwrap();
        let stop=Arc::new(AtomicBool::new(false));let wake=Arc::new(tokio::sync::Notify::new());let dir=root.clone();let signal=stop.clone();let notification=wake.clone();
        tauri::async_runtime::block_on(async {
            let worker=tauri::async_runtime::spawn(async move {run_notified(dir,signal,notification).await});let dir=root.clone();let began=Instant::now();
            let producer=std::thread::spawn(move ||{let mut file=fs::OpenOptions::new().append(true).open(dir.join("audio.pcm")).unwrap();for (i,block) in pcm.chunks(rate as usize/10*2).enumerate(){std::thread::sleep((began+Duration::from_millis((i as u64+1)*100)).saturating_duration_since(Instant::now()));file.write_all(block).unwrap();}file.sync_all().unwrap();Instant::now()});
            let stopped=tauri::async_runtime::spawn_blocking(move ||producer.join().unwrap()).await.unwrap();stop.store(true,Ordering::SeqCst);wake.notify_one();let cached_before_finish=root.join("live-0000.json").exists();let _=worker.await.unwrap();let text=finish(&root).await.unwrap();let elapsed=stopped.elapsed().as_secs_f64()*1000.;
            let lower=text.to_lowercase();assert!(lower.matches("carpeta").count()>=3,"Completed speech missing");assert!(lower.matches("prueba").count()>=4,"Final recorded speech missing");
            assert!(!lower.contains("gracias"),"A closing word was invented over the synthetic silent tail");
            assert!(cached_before_finish,"First minute must finish before stop in this paced fixture");
            assert!(!root.join("full-audio-fallback.json").exists(),"Silent-tail preparation must not break the join");
            let cached=Instant::now();assert_eq!(finish(&root).await.unwrap(),text);let report=serde_json::json!({"syntheticOnly":true,"seconds":65,"sampleRate":rate,"firstChunkCachedAtStop":cached_before_finish,"stopToTextMs":elapsed,"cachedRetryMs":cached.elapsed().as_secs_f64()*1000.,"fallback":root.join("full-audio-fallback.json").exists(),"text":text});fs::write(std::env::var_os("WHISPERA_LONG_RESULTS").expect("Results file"),serde_json::to_vec_pretty(&report).unwrap()).unwrap();
        });fs::remove_dir_all(root).unwrap();
    }
    #[test]
    #[ignore = "Real Groq, explicitly supplied synthetic audio only; includes stop, preparation and transcription"]
    fn synthetic_short_dictation_stop_to_text() {
        let fixture=PathBuf::from(std::env::var_os("WHISPERA_TIMING_FIXTURES").expect("Synthetic fixtures"));
        let reference:serde_json::Value=serde_json::from_slice(&fs::read(fixture.join("reference.json")).unwrap()).unwrap();assert_eq!(reference["syntheticOnly"],true);
        let mut wave=hound::WavReader::open(fixture.join("synthetic-20s.wav")).unwrap();let spec=wave.spec();let samples:Vec<i16>=wave.samples().map(Result::unwrap).collect();assert_eq!(samples.len() as f64/spec.sample_rate as f64,20.);
        crate::lossless_upload::configure(Path::new(env!("CARGO_MANIFEST_DIR")).join(if cfg!(windows){"../node_modules/ffmpeg-static/ffmpeg.exe"}else{"../node_modules/ffmpeg-static/ffmpeg"}));
        let output=PathBuf::from(std::env::var_os("WHISPERA_DICTATION_RESULTS").expect("Results file"));let mut rows=Vec::new();
        for trial in 0..6 { for optimized in if trial%2==0 {[false,true]}else{[true,false]} {
            crate::lossless_upload::BENCHMARK_BYPASS.store(!optimized,Ordering::SeqCst);
            let root=std::env::temp_dir().join(format!("whispera-dictation-timing-{}",uuid::Uuid::new_v4()));fs::create_dir(&root).unwrap();
            fs::write(root.join("session.json"),serde_json::to_vec(&audio::Manifest{id:"synthetic".into(),sample_rate:spec.sample_rate,created_at:"synthetic".into()}).unwrap()).unwrap();
            fs::write(root.join("audio.pcm"),samples.iter().flat_map(|sample|sample.to_le_bytes()).collect::<Vec<_>>()).unwrap();
            let mut settings=Settings::default();settings.language="es".into();prepare(&root,settings,vec![]).unwrap();
            let stop=Arc::new(AtomicBool::new(false));let wake=Arc::new(tokio::sync::Notify::new());let signal=stop.clone();let notification=wake.clone();let dir=root.clone();
            let worker=tauri::async_runtime::spawn(async move{run_notified(dir,signal,notification).await});
            std::thread::sleep(Duration::from_millis(20));let at=Instant::now();stop.store(true,Ordering::SeqCst);if optimized {wake.notify_one();}
            let text=tauri::async_runtime::block_on(async {worker.await.unwrap().unwrap();finish(&root).await.unwrap()});
            rows.push(serde_json::json!({"trial":trial,"warmup":trial==0,"optimized":optimized,"sampleRate":spec.sample_rate,"stopToTextMs":at.elapsed().as_secs_f64()*1000.,"text":text,"seconds":20.,"microphone":false,"pasteTested":false}));
            fs::write(&output,serde_json::to_vec_pretty(&rows).unwrap()).unwrap();assert!(text.to_lowercase().contains("carpeta"));fs::remove_dir_all(root).unwrap();
        }}
        crate::lossless_upload::BENCHMARK_BYPASS.store(false,Ordering::SeqCst);
    }
    #[test]
    fn stop_interrupts_idle_and_retry_waits_without_cancelling_audio_requests() {
        tauri::async_runtime::block_on(async {
            for delay in [Duration::from_millis(200),Duration::from_secs(4)] {
                let stop=Arc::new(AtomicBool::new(false));let wake=Arc::new(tokio::sync::Notify::new());
                let signal=stop.clone();let notification=wake.clone();
                let task=tauri::async_runtime::spawn(async move {wait_or_stop(&signal,&notification,delay).await});
                tokio::time::sleep(Duration::from_millis(10)).await;let at=Instant::now();stop.store(true,Ordering::SeqCst);wake.notify_one();
                assert!(tokio::time::timeout(Duration::from_secs(1),task).await.unwrap().unwrap());assert!(at.elapsed()<Duration::from_secs(1));
            }
            let stop=AtomicBool::new(true);assert!(wait_or_stop(&stop,&tokio::sync::Notify::new(),Duration::from_secs(4)).await);
        });
    }
    #[test]
    fn ambiguous_boundaries_fall_back_without_guessing_repeated_words() {
        let mut left = Cached {
            window: window(0, 121_000, 1000, false).unwrap(),
            text: "".into(),
            elapsed_ms: 0,
            alignment: Some(serde_json::json!([
                {"word":"hola,","start":59.5,"end":59.7}, {"word":"mundo","start":60.1,"end":60.5}
            ])),
        };
        let right = Cached {
            window: window(1, 121_000, 1000, false).unwrap(),
            text: "".into(),
            elapsed_ms: 0,
            alignment: Some(serde_json::json!([
                {"word":"Hola","start":0.5,"end":0.7}, {"word":"mundo.","start":1.1,"end":1.5}
            ])),
        };
        assert!(validate_join(&left, &right, 1000).is_ok());
        left.alignment = Some(
            serde_json::json!([{"word":"hola","start":59.9,"end":60.3},{"word":"mundo","start":60.4,"end":60.5}]),
        );
        assert!(fallback_eligible(
            &validate_join(&left, &right, 1000).unwrap_err()
        ));
        assert!(!fallback_eligible("Groq respondio HTTP 429"));
        assert!(!fallback_eligible("No se pudo conectar con Groq"));
    }
    #[test]
    fn short_recordings_and_fallback_recover_full_audio_cache() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        prepare(&dir, Settings::default(), vec![]).unwrap();
        atomic_json(
            &dir.join("session.json"),
            &audio::Manifest {
                id: "test".into(),
                sample_rate: 1000,
                created_at: "test".into(),
            },
        )
        .unwrap();
        fs::write(dir.join("audio.pcm"), vec![0; 2000]).unwrap();
        atomic_json(&dir.join("full-0000.json"), &"Texto completo.").unwrap();
        assert_eq!(
            tauri::async_runtime::block_on(finish(&dir)).unwrap(),
            "Texto completo."
        );
        atomic_json(&dir.join("full-audio-fallback.json"), &true).unwrap();
        assert_eq!(
            tauri::async_runtime::block_on(finish(&dir)).unwrap(),
            "Texto completo."
        );
        assert!(dir.join("audio.pcm").exists());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn recovery_uses_cache_in_order_and_applies_dictionary_once() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        prepare(
            &dir,
            Settings::default(),
            vec![Rule {
                id: "1".into(),
                source: "hola".into(),
                target: "hola mundo".into(),
                enabled: true,
            }],
        )
        .unwrap();
        atomic_json(
            &dir.join("session.json"),
            &audio::Manifest {
                id: "test".into(),
                sample_rate: 1000,
                created_at: "test".into(),
            },
        )
        .unwrap();
        fs::write(dir.join("audio.pcm"), vec![0; 120_100 * 2]).unwrap();
        for (i, text) in ["hola", "segunda", "final"].iter().enumerate().rev() {
            atomic_json(
                &dir.join(format!("live-{i:04}.json")),
                &Cached {
                    window: window(i as u64, 120_100, 1000, true).unwrap(),
                    text: (*text).into(),
                    elapsed_ms: 1,
                    alignment: Some(serde_json::json!([])),
                },
            )
            .unwrap();
        }
        tauri::async_runtime::block_on(async {
            assert_eq!(finish(&dir).await.unwrap(), "hola mundo segunda final");
            assert_eq!(finish(&dir).await.unwrap(), "hola mundo segunda final");
        });
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn stopped_worker_does_not_create_or_submit_parts() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        prepare(&dir, Settings::default(), vec![]).unwrap();
        // No PCM exists: a stopped worker must return before reading or uploading.
        tauri::async_runtime::block_on(run(dir.clone(), Arc::new(AtomicBool::new(true)))).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn malformed_cache_does_not_silently_drop_audio() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("live-0000.json"), b"{").unwrap();
        let p = Plan {
            version: 1,
            settings: Settings::default(),
            rules: vec![],
        };
        let w = window(0, 100, 1000, true).unwrap();
        assert!(tauri::async_runtime::block_on(part(
            &dir,
            0,
            w,
            1000,
            &p,
            &AtomicBool::new(false),
            &tokio::sync::Notify::new()
        ))
        .is_err());
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    #[ignore = "Explicit opt-in: sends only the existing public MInDS-14 fixture to Groq; takes 3 minutes"]
    fn benchmark_three_minutes_public() {
        assert_eq!(
            std::env::var("WHISPERA_RUN_PUBLIC_BENCHMARK").as_deref(),
            Ok("1")
        );
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .unwrap();
        let fixtures = root.join(".local/benchmarks/groq-public-es-20260915");
        let out = root.join(".local/benchmarks").join(format!(
            "incremental-{}",
            chrono::Utc::now().format("%Y%m%d-%H%M%S")
        ));
        fs::create_dir_all(&out).unwrap();
        let mut base = vec![];
        let mut rate = 0;
        for index in (0..100).step_by(9) {
            let converted = out.join(format!("source-{index:03}.wav"));
            assert!(std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(fixtures.join(format!("sample-{index:03}.wav")))
                .args(["-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"])
                .arg(&converted)
                .status()
                .unwrap()
                .success());
            let mut reader = hound::WavReader::open(converted).unwrap();
            let spec = reader.spec();
            assert_eq!((spec.channels, spec.bits_per_sample), (1, 16));
            if rate == 0 {
                rate = spec.sample_rate;
            }
            assert_eq!(rate, spec.sample_rate);
            base.extend(reader.samples::<i16>().map(Result::unwrap));
        }
        let samples: Vec<i16> = base
            .iter()
            .copied()
            .cycle()
            .take(rate as usize * 180)
            .collect();
        let pcm: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let baseline = out.join("baseline");
        let live = out.join("live");
        for dir in [&baseline, &live] {
            fs::create_dir(dir).unwrap();
            atomic_json(
                &dir.join("session.json"),
                &audio::Manifest {
                    id: "public-benchmark".into(),
                    sample_rate: rate,
                    created_at: chrono::Utc::now().to_rfc3339(),
                },
            )
            .unwrap();
        }
        fs::write(baseline.join("audio.pcm"), &pcm).unwrap();
        fs::write(live.join("audio.pcm"), []).unwrap();
        let settings = Settings::default();
        prepare(&live, settings.clone(), vec![]).unwrap();
        let mut report = serde_json::json!({
            "source":"https://huggingface.co/datasets/PolyAI/minds14",
            "license":"CC-BY-4.0; PolyAI, Gerz et al. 2021",
            "fixture":"12 public es-ES clips concatenated and repeated to exactly 180 s; NOT continuous natural dictation",
            "method":"Real-time PCM replay; same Rust segmentation/queue/Groq/merge code as app. No microphone, user audio, dictionary or clipboard. Normal path includes existing silence trimming; live preserves timestamps. Latencies include preparation/upload/API/merge, exclude desktop paste. Single paced trial, baseline repeated before/after.",
            "duration_seconds":180,"sample_rate":rate,"model":settings.model,"baseline":[]
        });
        tauri::async_runtime::block_on(async {
            for round in 0..2 {
                let began = Instant::now();
                let mut texts = vec![];
                for path in audio::materialize(&baseline, 16_000_000).unwrap() {
                    let path = audio::trimmed_copy(&path).unwrap().unwrap();
                    texts.push(groq::transcribe_raw(&path, &settings, &[]).await.unwrap());
                }
                let ms = began.elapsed().as_secs_f64() * 1000.;
                report["baseline"].as_array_mut().unwrap().push(
                    serde_json::json!({"round":round,"wait_ms":ms,"text":texts.join("\n\n")}),
                );
                fs::write(
                    out.join("results.json"),
                    serde_json::to_vec_pretty(&report).unwrap(),
                )
                .unwrap();
                println!("Baseline {round}: {ms:.1} ms");
            }
            let stopped = Arc::new(AtomicBool::new(false));
            let worker = tauri::async_runtime::spawn(run(live.clone(), stopped.clone()));
            let dir = live.clone();
            let began = Instant::now();
            let producer = std::thread::spawn(move || {
                let mut file = File::options()
                    .append(true)
                    .open(dir.join("audio.pcm"))
                    .unwrap();
                let bytes_per_tick = rate as usize * 2 / 10;
                for (index, block) in pcm.chunks(bytes_per_tick).enumerate() {
                    let due = began + Duration::from_millis((index as u64 + 1) * 100);
                    std::thread::sleep(due.saturating_duration_since(Instant::now()));
                    file.write_all(block).unwrap();
                    if index % 10 == 9 {
                        file.sync_data().unwrap();
                    }
                }
                file.sync_all().unwrap();
                Instant::now()
            });
            let stopped_at = tauri::async_runtime::spawn_blocking(move || producer.join().unwrap())
                .await
                .unwrap();
            let ready_before_stop = fs::read_dir(&live)
                .unwrap()
                .flatten()
                .filter(|e| {
                    e.file_name().to_string_lossy().starts_with("live-")
                        && e.path().extension().is_some_and(|x| x == "json")
                })
                .count();
            stopped.store(true, Ordering::SeqCst);
            worker.await.unwrap().unwrap();
            let text = finish(&live).await.unwrap();
            let wait_ms = stopped_at.elapsed().as_secs_f64() * 1000.;
            report["incremental"] = serde_json::json!({"wait_ms":wait_ms,"ready_before_stop":ready_before_stop,"replay_wall_ms":stopped_at.duration_since(began).as_secs_f64()*1000.,"text":text});
            let parts: Vec<serde_json::Value> = (0..3)
                .filter_map(|i| {
                    serde_json::from_slice(&fs::read(live.join(format!("live-{i:04}.json"))).ok()?)
                        .ok()
                })
                .collect();
            report["parts"] = serde_json::json!(parts);
            report["fallback"] = serde_json::json!(live.join("full-audio-fallback.json").exists());
            fs::write(
                out.join("results.json"),
                serde_json::to_vec_pretty(&report).unwrap(),
            )
            .unwrap();
            println!("Incremental: {wait_ms:.1} ms after stop, {ready_before_stop} parts ready");
            let started = Instant::now();
            let mut texts = vec![];
            for path in audio::materialize(&baseline, 16_000_000).unwrap() {
                texts.push(
                    groq::transcribe_raw(&audio::trimmed_copy(&path).unwrap().unwrap(), &settings, &[])
                        .await
                        .unwrap(),
                );
            }
            let ms = started.elapsed().as_secs_f64() * 1000.;
            report["baseline"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({"round":2,"wait_ms":ms,"text":texts.join("\n\n")}));
            fs::write(
                out.join("results.json"),
                serde_json::to_vec_pretty(&report).unwrap(),
            )
            .unwrap();
            println!(
                "Baseline after replay: {ms:.1} ms; report: {}",
                out.display()
            );
            // Re-running finish must use cached results and work without a new request.
            let cached = Instant::now();
            assert_eq!(finish(&live).await.unwrap(), text);
            println!(
                "Cached recovery: {:.1} ms",
                cached.elapsed().as_secs_f64() * 1000.
            );
        });
    }
    #[test]
    fn intervals_cover_tail_and_wait_for_context() {
        assert!(window(0, 60_000, 1000, false).is_none());
        assert_eq!(
            window(0, 61_000, 1000, false).unwrap(),
            Window {
                start: 0,
                end: 60_000,
                from: 0,
                to: 61_000
            }
        );
        let second = window(1, 120_200, 1000, true).unwrap();
        assert_eq!(
            (second.start, second.end, second.from, second.to),
            (60_000, 120_000, 59_000, 120_200)
        );
        assert_eq!(window(2, 120_200, 1000, true).unwrap().end, 120_200);
        assert!(window(3, 180_000, 1000, true).is_none());
        assert!(window(0, 0, 1000, true).is_none());
        assert!(window(0, 20, 0, true).is_none());
    }
    #[test]
    fn boundary_words_belong_to_only_one_interval() {
        let a = window(0, 121_000, 1000, false).unwrap();
        let b = window(1, 121_000, 1000, false).unwrap();
        let first = serde_json::json!({"words":[{"word":"antes","start":59.0,"end":59.5},{"word":"cruce","start":59.8,"end":60.2}]});
        let second = serde_json::json!({"words":[{"word":"antes","start":0.0,"end":0.5},{"word":"cruce","start":0.8,"end":1.2},{"word":"despues","start":1.3,"end":1.8}]});
        assert_eq!(owned_text(&first, &a, 1000).unwrap(), "antes");
        assert_eq!(owned_text(&second, &b, 1000).unwrap(), "cruce despues");
        assert!(owned_text(&serde_json::json!({"text":"hola"}), &a, 1000).is_err());
        let last = window(2, 120_500, 1000, true).unwrap();
        let overshoot = serde_json::json!({"words":[{"word":"última","start":1.35,"end":1.75}]});
        assert_eq!(owned_text(&overshoot, &last, 1000).unwrap(), "última");
    }
    #[test]
    fn snapshots_preserve_source_and_include_exact_samples() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let pcm: Vec<u8> = (0..100i16).flat_map(i16::to_le_bytes).collect();
        fs::write(dir.join("audio.pcm"), &pcm).unwrap();
        let path = wav(
            &dir,
            0,
            &Window {
                start: 10,
                end: 20,
                from: 9,
                to: 21,
            },
            1000,
        )
        .unwrap();
        let mut reader = hound::WavReader::open(path).unwrap();
        assert_eq!(
            reader
                .samples::<i16>()
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            (9..21i16).collect::<Vec<_>>()
        );
        assert_eq!(fs::read(dir.join("audio.pcm")).unwrap(), pcm);
        fs::remove_dir_all(dir).unwrap();
    }
}
