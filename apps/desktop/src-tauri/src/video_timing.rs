//! Cheap local timing bookkeeping; no extra transcription or video decoding.
use crate::{groq, storage::Rule};
use serde::{Deserialize, Serialize};
use std::{fs::File, io::{Read, Seek, SeekFrom}, path::Path};

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Cue { pub start: f64, pub end: f64, pub text: String }
#[derive(Clone, Debug, Default)]
pub struct TimedText { pub text: String, pub cues: Vec<Cue>, pub approximate: bool }

fn words(text: &str) -> String { text.split_whitespace().collect::<Vec<_>>().join(" ") }
pub fn parse(value: &serde_json::Value, rules: &[Rule], duration: Option<f64>) -> Result<TimedText, String> {
    let text = value["text"].as_str().ok_or("Groq no devolvió texto")?;
    let segments = value["segments"].as_array();
    let mut texts=vec![text];
    if let Some(segments)=segments { texts.extend(segments.iter().map(|segment|segment["text"].as_str().unwrap_or_default().trim())); }
    let mut corrected=groq::corrections_many(&texts,rules).into_iter();
    let mut result = TimedText { text: corrected.next().unwrap_or_default(), cues: Vec::new(), approximate: false };
    let Some(segments) = segments else { return Ok(result); };
    for (segment,corrected) in segments.iter().zip(corrected) {
        let (Some(start), Some(end), Some(text)) = (segment["start"].as_f64(), segment["end"].as_f64(), segment["text"].as_str()) else { result.cues.clear(); return Ok(result); };
        if !start.is_finite() || !end.is_finite() || start < 0. || end < start
            || duration.is_some_and(|limit| start > limit || end > limit + 0.25)
            || result.cues.last().is_some_and(|cue| start < cue.start) {
            result.cues.clear(); return Ok(result);
        }
        if text.trim().is_empty() { continue; }
        result.cues.push(Cue { start, end: duration.map_or(end, |limit|end.min(limit)), text: corrected });
    }
    // Dictionary rules can span API segments. Never export an incomplete or
    // differently corrected transcript just to retain more timestamp labels.
    let combined = result.cues.iter().map(|cue|cue.text.as_str()).collect::<Vec<_>>().join(" ");
    if words(&combined) != words(&result.text) { result.cues.clear(); }
    Ok(result)
}

pub fn wav_seconds(path: &Path) -> Option<f64> {
    let wave = hound::WavReader::open(path).ok()?;
    let rate = wave.spec().sample_rate;
    (rate > 0).then(|| wave.duration() as f64 / rate as f64)
}

// Subscription providers (Codex/Claude) return only text. For video transcripts we
// still need usable timestamps, so they are estimated locally from the WAV already
// prepared for each 300 s part: speech regions come from frame energy (with a noise
// floor and short-pause bridging), the text is split into sentences/clauses, and each
// cue is placed proportionally inside its nearest speech region. These are estimates,
// not recognized word boundaries: they can drift during long continuous speech and
// must be labelled as approximate wherever they are shown or exported.
const APPROX_FRAME_SECONDS: f64 = 0.02;
const APPROX_SPEECH_GATE: f64 = 0.02;
const APPROX_FLOOR_MARGIN: f64 = 3.0;
const APPROX_MIN_SPEECH_FRAMES: usize = 5; // 100 ms
const APPROX_BRIDGE_FRAMES: usize = 12; // 240 ms
const APPROX_PAD_SECONDS: f64 = 0.04;
const APPROX_MAX_CUE_CHARS: usize = 140;

pub fn approximate(text: &str, wav: &Path) -> Vec<Cue> {
    if text.trim().is_empty() { return Vec::new(); }
    let Some(duration) = wav_seconds(wav) else { return Vec::new(); };
    let regions = wav_levels(wav)
        .map(|(levels, frame_seconds)| speech_regions(&levels, frame_seconds, duration))
        .unwrap_or_default();
    distribute(text, duration, &regions)
}

fn wav_levels(wav: &Path) -> Option<(Vec<f32>, f64)> {
    let mut reader = hound::WavReader::open(wav).ok()?;
    let spec = reader.spec();
    if spec.sample_rate == 0 || spec.channels == 0 { return None; }
    let channels = usize::from(spec.channels);
    let frame_per_channel = ((f64::from(spec.sample_rate) * APPROX_FRAME_SECONDS).round() as usize).max(1);
    let frame_units = frame_per_channel.checked_mul(channels)?;
    let mut levels = Vec::new();
    let (mut sum, mut count) = (0f64, 0usize);
    match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Int, 16) => {
            for sample in reader.samples::<i16>() {
                let value = f64::from(sample.ok()?) / 32768.;
                sum += value * value;
                count += 1;
                if count == frame_units {
                    levels.push((sum / count as f64).sqrt() as f32);
                    sum = 0.; count = 0;
                }
            }
        }
        (hound::SampleFormat::Float, 32) => {
            for sample in reader.samples::<f32>() {
                let value = f64::from(sample.ok()?);
                sum += value * value;
                count += 1;
                if count == frame_units {
                    levels.push((sum / count as f64).sqrt() as f32);
                    sum = 0.; count = 0;
                }
            }
        }
        _ => return None,
    }
    if count > 0 { levels.push((sum / count as f64).sqrt() as f32); }
    let frame_seconds = frame_per_channel as f64 / f64::from(spec.sample_rate);
    Some((levels, frame_seconds))
}

fn speech_regions(levels: &[f32], frame_seconds: f64, duration: f64) -> Vec<(f64, f64)> {
    if levels.is_empty() || frame_seconds <= 0. { return Vec::new(); }
    let mut sorted = levels.to_vec();
    let nth = sorted.len() / 5;
    let (_, floor, _) = sorted.select_nth_unstable_by(nth, f32::total_cmp);
    let gate = (APPROX_SPEECH_GATE.max(f64::from(*floor).max(0.002) * APPROX_FLOOR_MARGIN)) as f32;
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut start = None;
    for (index, &level) in levels.iter().enumerate() {
        match (level > gate, start) {
            (true, None) => start = Some(index),
            (false, Some(from)) => { runs.push((from, index)); start = None; }
            _ => {}
        }
    }
    if let Some(from) = start { runs.push((from, levels.len())); }
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (from, to) in runs {
        if to - from < APPROX_MIN_SPEECH_FRAMES { continue; }
        if let Some(last) = merged.last_mut() {
            if from - last.1 <= APPROX_BRIDGE_FRAMES { last.1 = to; continue; }
        }
        merged.push((from, to));
    }
    merged.into_iter().filter_map(|(from, to)| {
        let start = (from as f64 * frame_seconds - APPROX_PAD_SECONDS).max(0.);
        let end = (to as f64 * frame_seconds + APPROX_PAD_SECONDS).min(duration);
        (end > start).then_some((start, end))
    }).collect()
}

fn ends_sentence(token: &str) -> bool {
    token.trim_end_matches(|c: char| "\"'»”’)]}".contains(c)).chars().last().is_some_and(|c| ".!?…".contains(c))
}

fn ends_clause(token: &str) -> bool {
    token.trim_end_matches(|c: char| "\"'»”’)]}".contains(c)).chars().last().is_some_and(|c| ",;:—".contains(c))
}

fn split_cues(text: &str) -> Vec<String> {
    fn flush(current: &mut Vec<&str>, chars: &mut usize, cues: &mut Vec<String>) {
        if !current.is_empty() {
            cues.push(current.join(" "));
            current.clear();
            *chars = 0;
        }
    }
    let mut cues = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut chars = 0usize;
    for line in text.lines() {
        if line.trim().is_empty() { flush(&mut current, &mut chars, &mut cues); continue; }
        for token in line.split_whitespace() {
            let length = token.chars().count();
            if !current.is_empty() && chars + 1 + length > APPROX_MAX_CUE_CHARS {
                flush(&mut current, &mut chars, &mut cues);
            }
            chars += length + if current.is_empty() { 0 } else { 1 };
            current.push(token);
            if ends_sentence(token) || chars >= APPROX_MAX_CUE_CHARS || (ends_clause(token) && chars >= APPROX_MAX_CUE_CHARS * 2 / 3) {
                flush(&mut current, &mut chars, &mut cues);
            }
        }
    }
    flush(&mut current, &mut chars, &mut cues);
    cues
}

fn cue_weight(cue: &str) -> f64 {
    cue.chars().filter(|c| c.is_alphanumeric()).count().max(1) as f64
}

fn region_at(timeline: &[(f64, f64)], elapsed: f64) -> usize {
    let mut acc = 0.;
    for (index, &(start, end)) in timeline.iter().enumerate() {
        let length = end - start;
        if elapsed < acc + length || index + 1 == timeline.len() { return index; }
        acc += length;
    }
    0
}

pub fn distribute(text: &str, duration: f64, regions: &[(f64, f64)]) -> Vec<Cue> {
    if !duration.is_finite() || duration <= 0. { return Vec::new(); }
    let chunks = split_cues(text);
    if chunks.is_empty() { return Vec::new(); }
    let mut timeline: Vec<(f64, f64)> = regions.iter().filter_map(|&(start, end)| {
        let start = start.clamp(0., duration);
        let end = end.clamp(0., duration);
        (end > start).then_some((start, end))
    }).collect();
    if timeline.is_empty() { timeline.push((0., duration)); }
    let total_speech: f64 = timeline.iter().map(|(start, end)| end - start).sum();
    if total_speech <= 0. { return Vec::new(); }
    if chunks.len() == 1 {
        let start = timeline.first().map_or(0., |region| region.0);
        let end = timeline.last().map_or(duration, |region| region.1);
        return vec![Cue { start, end, text: chunks.into_iter().next().unwrap_or_default() }];
    }
    let total_weight: f64 = chunks.iter().map(|chunk| cue_weight(chunk)).sum();
    let mut regions_for_cue = Vec::with_capacity(chunks.len());
    let mut cumulative = 0.;
    for chunk in &chunks {
        let weight = cue_weight(chunk);
        let center = (cumulative + weight / 2.) / total_weight * total_speech;
        cumulative += weight;
        regions_for_cue.push(region_at(&timeline, center));
    }
    let mut cues = Vec::with_capacity(chunks.len());
    let mut index = 0;
    while index < chunks.len() {
        let region = regions_for_cue[index];
        let next = regions_for_cue[index..].iter().position(|&value| value != region).map_or(chunks.len(), |offset| index + offset);
        let group = &chunks[index..next];
        let (start, end) = timeline[region];
        let length = end - start;
        let group_weight: f64 = group.iter().map(|chunk| cue_weight(chunk)).sum();
        let mut consumed = 0.;
        for (position, chunk) in group.iter().enumerate() {
            let weight = cue_weight(chunk);
            let cue_start = start + consumed / group_weight * length;
            consumed += weight;
            let cue_end = if position + 1 == group.len() { end } else { start + consumed / group_weight * length };
            cues.push(Cue { start: cue_start, end: cue_end.max(cue_start), text: chunk.clone() });
        }
        index = next;
    }
    cues
}

fn timestamp(seconds: f64) -> String {
    let ms = (seconds.max(0.) * 1000.).round() as u64;
    format!("{:02}:{:02}:{:02}.{:03}",ms/3_600_000,ms/60_000%60,ms/1000%60,ms%1000)
}
#[cfg(test)]
pub fn render(text: &str, cues: &[Cue], complete: bool) -> String {
    render_timed(text, cues, complete, false)
}
pub fn render_timed(text: &str, cues: &[Cue], complete: bool, approximate: bool) -> String {
    if !complete || cues.is_empty() { return text.to_owned(); }
    let lines = cues.iter().map(|cue|format!("[{}–{}] {}",timestamp(cue.start),timestamp(cue.end),cue.text.trim())).collect::<Vec<_>>().join("\n");
    if approximate {
        format!("Tiempos aproximados (estimados a partir de las pausas del audio).\n{lines}")
    } else {
        lines
    }
}

// Read only the movie header. Paused/reframed parts must use their encoded MP4
// duration, not wall-clock waiting or rounded 300-second chunk numbers.
pub fn mp4_seconds(path: &Path) -> Option<f64> {
    fn find(file: &mut File, mut at: u64, limit: u64, kind: &[u8;4]) -> Option<(u64,u64)> {
        while at.checked_add(8)? <= limit {
            file.seek(SeekFrom::Start(at)).ok()?;
            let mut header = [0;8]; file.read_exact(&mut header).ok()?;
            let short = u32::from_be_bytes(header[..4].try_into().ok()?) as u64;
            let (size,head) = match short {
                0 => (limit.checked_sub(at)?,8),
                1 => { let mut long=[0;8];file.read_exact(&mut long).ok()?;(u64::from_be_bytes(long),16) },
                _ => (short,8),
            };
            let end=at.checked_add(size)?;
            if size < head || end > limit { return None; }
            if &header[4..] == kind { return Some((at+head,end)); }
            at=end;
        }
        None
    }
    let mut file=File::open(path).ok()?;let size=file.metadata().ok()?.len();
    let (movie,end)=find(&mut file,0,size,b"moov")?;
    let (header,end)=find(&mut file,movie,end,b"mvhd")?;
    file.seek(SeekFrom::Start(header)).ok()?;
    let mut version=[0;4];file.read_exact(&mut version).ok()?;
    let offset=match version[0] {0=>12,1=>20,_=>return None};
    let length=if version[0]==0 {8}else{12};
    if header.checked_add(offset+length)? > end {return None;}
    file.seek(SeekFrom::Start(header+offset)).ok()?;
    let mut data=[0;12];file.read_exact(&mut data[..length as usize]).ok()?;
    let scale=u32::from_be_bytes(data[..4].try_into().ok()?) as f64;
    let units=if version[0]==0 {u32::from_be_bytes(data[4..8].try_into().ok()?) as f64}else{u64::from_be_bytes(data[4..12].try_into().ok()?) as f64};
    let seconds=units/scale;
    (scale>0. && seconds.is_finite() && seconds>0.).then_some(seconds)
}

pub fn record_part_duration(video: &Path, directory: &Path) {
    if let Some(seconds)=mp4_seconds(video) {
        if let Ok(data)=serde_json::to_vec(&serde_json::json!({"videoSeconds":seconds})) {
            let _=std::fs::write(directory.join("speech-timing.json"),data);
        }
    }
}
pub fn part_seconds(directory: &Path) -> Option<f64> {
    let file=File::open(directory.join("speech-timing.json")).ok()?;
    let value:serde_json::Value=serde_json::from_reader(file.take(4096)).ok()?;
    let seconds=value["videoSeconds"].as_f64()?;
    (seconds.is_finite() && seconds>0.).then_some(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn segment_times_preserve_text_and_use_recorded_silence() {
        let result=parse(&serde_json::json!({"text":"Hola. Adiós.","segments":[{"start":2.,"end":3.,"text":" Hola."},{"start":7.,"end":9.,"text":" Adiós."}]}),&[],Some(20.)).unwrap();
        assert_eq!(result.text,"Hola. Adiós.");assert_eq!(result.cues.len(),2);
        assert_eq!(render(&result.text,&result.cues,true),"[00:00:02.000–00:00:03.000] Hola.\n[00:00:07.000–00:00:09.000] Adiós.");
    }
    #[test] fn malformed_or_missing_timing_keeps_all_text_without_repeating_api_calls() {
        for segments in [serde_json::json!(null),serde_json::json!([{"start":-1.,"end":2.,"text":"Hola"}]),serde_json::json!([{"start":1.,"end":40.,"text":"Hola"}]),serde_json::json!([{"start":1.,"end":2.,"text":"Otro texto"}])] {
            let result=parse(&serde_json::json!({"text":"Hola","segments":segments}),&[],Some(20.)).unwrap();assert!(result.cues.is_empty());assert_eq!(render(&result.text,&result.cues,true),"Hola");
        }
    }
    #[test] fn dictionary_replacements_keep_original_interval_or_fall_back_to_full_correct_text() {
        let rules=vec![Rule{id:"1".into(),source:"grok desktop".into(),target:"Groq".into(),enabled:true}];
        let result=parse(&serde_json::json!({"text":"grok desktop","segments":[{"start":0.,"end":1.,"text":"grok"},{"start":1.,"end":2.,"text":" desktop"}]}),&rules,Some(3.)).unwrap();
        assert_eq!(result.text,"Groq");assert!(result.cues.is_empty());
    }
    #[test] fn incomplete_second_segment_never_exports_only_the_first_sentence() {
        let value=serde_json::json!({"text":"Hola. Adiós.","segments":[{"start":0.,"end":1.,"text":"Hola."},{"start":2.,"text":"Adiós."}]});
        let result=parse(&value,&[],Some(3.)).unwrap();assert!(result.cues.is_empty());assert_eq!(result.text,"Hola. Adiós.");
    }
    #[test] fn old_cached_transcripts_remain_plain_and_long_times_do_not_wrap_hours() {
        assert_eq!(render("Texto anterior",&[],false),"Texto anterior");assert_eq!(timestamp(3661.125),"01:01:01.125");
    }
    fn write_wav(path: &Path, parts: &[(f64, bool)]) {
        let mut writer = hound::WavWriter::create(path, hound::WavSpec { channels: 1, sample_rate: 16000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int }).unwrap();
        let mut index = 0usize;
        for &(seconds, audible) in parts {
            for _ in 0..(seconds * 16000.) as usize {
                if audible {
                    let sample = ((index as f64 * 0.08).sin() * 11000.) as i16;
                    writer.write_sample(sample).unwrap();
                    index += 1;
                } else {
                    writer.write_sample(0i16).unwrap();
                }
            }
        }
        writer.finalize().unwrap();
    }

    #[test] fn approximate_timing_places_cues_in_speech_regions_and_skips_long_pauses() {
        let root=std::env::temp_dir().join(format!("timed-approx-{}",uuid::Uuid::new_v4()));std::fs::create_dir(&root).unwrap();let wav=root.join("speech.wav");
        write_wav(&wav,&[(0.8,true),(1.2,false),(0.8,true)]);
        let text="Hola mundo. Segunda frase.";
        let cues=approximate(text,&wav);
        assert_eq!(cues.len(),2,"{cues:?}");
        assert_eq!(words(&cues.iter().map(|cue|cue.text.clone()).collect::<Vec<_>>().join(" ")),words(text));
        assert!(cues[0].start>=0. && cues[0].start<=0.08,"{cues:?}");
        assert!((cues[0].end-0.84).abs()<0.08,"{cues:?}");
        assert!(!cues.iter().any(|cue|cue.start>0.9 && cue.start<1.9),"cue crossed the pause: {cues:?}");
        assert!((cues[1].start-1.96).abs()<0.08,"{cues:?}");
        assert!((cues[1].end-2.84).abs()<0.08,"{cues:?}");
        assert!(cues.windows(2).all(|w|w[0].end<=w[1].start+0.000001));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test] fn approximate_timing_falls_back_when_no_speech_or_audio_is_unreadable() {
        let root=std::env::temp_dir().join(format!("timed-fallback-{}",uuid::Uuid::new_v4()));std::fs::create_dir(&root).unwrap();
        let silence=root.join("silence.wav");write_wav(&silence,&[(1.0,false)]);
        let cues=approximate("Una frase.", &silence);
        assert_eq!(cues.len(),1);assert_eq!(cues[0].start,0.);assert!((cues[0].end-1.).abs()<0.000001);
        let missing=root.join("missing.wav");assert!(approximate("Texto.", &missing).is_empty());
        let cues=distribute("Uno. Dos. Tres.",3.0,&[]);
        assert_eq!(cues.len(),3);assert!((cues[0].end-0.9).abs()<0.000001);assert!((cues[1].start-0.9).abs()<0.000001);assert!((cues[2].end-3.).abs()<0.000001);
        // A single cue covers the whole spoken span instead of picking one middle region.
        let cues=distribute("Una sola frase larga.",10.,&[(1.,2.),(6.,8.)]);
        assert_eq!(cues.len(),1);assert_eq!(cues[0].start,1.);assert_eq!(cues[0].end,8.);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test] fn approximate_render_is_labelled_and_long_text_stays_within_cue_limits() {
        let text=(1..=10).map(|index|format!("Esta es la oración número {index} de una transcripción larga sin marcas exactas.")).collect::<Vec<_>>().join(" ");
        let cues=distribute(&text,30.,&[(0.,30.)]);
        assert!(cues.len()>=3);assert!(cues.iter().all(|cue|cue.text.chars().count()<=140));
        assert_eq!(words(&cues.iter().map(|cue|cue.text.clone()).collect::<Vec<_>>().join(" ")),words(&text));
        assert!(cues.windows(2).all(|w|w[0].end<=w[1].start+0.000001 && w[1].start>=w[0].start));
        let rendered=render_timed("Hola.", &[Cue{start:0.2,end:1.4,text:"Hola.".into()}], true, true);
        assert!(rendered.starts_with("Tiempos aproximados"));
        assert!(rendered.contains("[00:00:00.200–00:00:01.400] Hola."));
        assert_eq!(render_timed("Hola.", &[Cue{start:0.2,end:1.4,text:"Hola.".into()}], true, false), "[00:00:00.200–00:00:01.400] Hola.");
    }

    #[test] fn reads_movie_duration_without_decoding_and_rejects_truncated_boxes() {
        let root=std::env::temp_dir().join(format!("timed-mp4-{}",uuid::Uuid::new_v4()));std::fs::create_dir(&root).unwrap();let path=root.join("test.mp4");
        fn boxed(kind:&[u8;4],data:Vec<u8>)->Vec<u8>{let mut value=((data.len()+8) as u32).to_be_bytes().to_vec();value.extend_from_slice(kind);value.extend(data);value}
        for version in [0u8,1] {
            let mut data=vec![0;if version==0 {20}else{32}];data[0]=version;let at=if version==0{12}else{20};data[at..at+4].copy_from_slice(&1000u32.to_be_bytes());
            if version==0 {data[at+4..at+8].copy_from_slice(&2345u32.to_be_bytes());}else{data[at+4..at+12].copy_from_slice(&2345u64.to_be_bytes());}
            let bytes=boxed(b"moov",boxed(b"mvhd",data));std::fs::write(&path,&bytes).unwrap();assert_eq!(mp4_seconds(&path),Some(2.345));
            record_part_duration(&path,&root);assert_eq!(part_seconds(&root),Some(2.345));
            std::fs::write(&path,&bytes[..bytes.len()-1]).unwrap();assert_eq!(mp4_seconds(&path),None);
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
