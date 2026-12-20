//! Reduce upload bytes in memory without resampling or changing even one PCM sample.
use std::{io::Cursor, path::PathBuf, sync::OnceLock};
static ENCODER:OnceLock<PathBuf>=OnceLock::new();
#[cfg(test)]
pub static BENCHMARK_BYPASS:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
pub fn configure(binary:PathBuf) {let _=ENCODER.set(binary);}
pub fn ffmpeg_binary()->Option<PathBuf> {ENCODER.get().cloned()}
pub async fn prepare(bytes:Vec<u8>,extension:String)->(Vec<u8>,String) {
    #[cfg(test)]
    if BENCHMARK_BYPASS.load(std::sync::atomic::Ordering::SeqCst) {return (bytes,extension);}
    if extension!="wav" || bytes.len()<512_000 {return (bytes,extension);}
    // Pure-Rust in-process FLAC: no ffmpeg.exe spawn, no temp files, no antivirus delay.
    let compressed=tauri::async_runtime::spawn_blocking(move||{
        let compressed=encode_in_memory(&bytes);(bytes,compressed)
    }).await;
    match compressed {
        Ok((_,Some(flac)))=>{crate::trace::mark("flac ok");(flac,"flac".into())}
        Ok((original,None))=>{crate::trace::mark("flac fallback");(original,extension)}
        Err(error)=>{ // A worker panic is not a successful upload of partial audio.
            // The caller propagates this as an invalid empty payload; never infer text.
            eprintln!("Audio upload preparation failed: {error}");(Vec::new(),extension)
        }
    }
}
fn encode_in_memory(bytes:&[u8])->Option<Vec<u8>> {
    use flacenc::{bitsink::ByteSink, component::BitRepr, config::Encoder as FlacConfig, error::Verify, source::MemSource};
    let mut reader=hound::WavReader::new(Cursor::new(bytes)).ok()?;
    let spec=reader.spec();
    // Do not quantize floating-point or higher-depth sources into 16-bit audio.
    if spec.sample_format!=hound::SampleFormat::Int || spec.bits_per_sample!=16 {return None;}
    let mut samples=Vec::with_capacity(reader.len() as usize);
    for sample in reader.samples::<i16>() {samples.push(i32::from(sample.ok()?));}
    if samples.is_empty() {return None;}
    let config=FlacConfig::default().into_verified().ok()?;
    let source=MemSource::from_samples(&samples, usize::from(spec.channels), 16, spec.sample_rate as usize);
    let stream=flacenc::encode_with_fixed_block_size(&config, source, config.block_size).ok()?;
    let mut sink=ByteSink::new();
    stream.write(&mut sink).ok()?;
    let compressed=sink.into_inner();
    if compressed.len()>=bytes.len() || compressed.len()<4 {return None;}
    compressed.starts_with(b"fLaC").then_some(compressed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path, time::Duration};
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            for name in ["input.wav","upload.flac"] {let _=fs::remove_file(self.0.join(name));}
            let _=fs::remove_dir(&self.0);
        }
    }
    #[test]
    fn compressed_upload_decodes_to_every_original_sample_and_failure_preserves_source() {
        let binary=Path::new(env!("CARGO_MANIFEST_DIR")).join(if cfg!(windows){"../node_modules/ffmpeg-static/ffmpeg.exe"}else{"../node_modules/ffmpeg-static/ffmpeg"});
        let mut cursor=Cursor::new(Vec::new());let spec=hound::WavSpec{channels:2,sample_rate:48000,bits_per_sample:16,sample_format:hound::SampleFormat::Int};
        let expected:Vec<i16>=(0..48000*2*4).map(|i|((i%200) as i16-100)*123).collect();
        {let mut writer=hound::WavWriter::new(&mut cursor,spec).unwrap();for sample in &expected {writer.write_sample(*sample).unwrap();}writer.finalize().unwrap();}
        let original=cursor.into_inner();let compressed=encode_in_memory(&original).unwrap();assert!(compressed.len()<original.len());
        let root=Scratch(std::env::temp_dir().join(format!("whispera-upload-test-{}",uuid::Uuid::new_v4())));fs::create_dir(&root.0).unwrap();let input=root.0.join("upload.flac");let output=root.0.join("input.wav");fs::write(&input,compressed).unwrap();
        let mut command=crate::replay::command(&binary);command.args(["-hide_banner","-loglevel","error","-y","-i"]).arg(&input).args(["-c:a","pcm_s16le"]).arg(&output).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());crate::replay::run_command(&mut command,Duration::from_secs(10)).unwrap();
        let mut decoded=hound::WavReader::open(output).unwrap();assert_eq!(decoded.spec(),spec);assert_eq!(decoded.samples::<i16>().map(Result::unwrap).collect::<Vec<_>>(),expected);
        assert!(encode_in_memory(b"not audio").is_none());assert_eq!(original.len(),44+expected.len()*2);
    }
}
