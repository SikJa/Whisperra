//! Bounded PCM history for the optional replay audio. Nothing runs when audio is off.
#[cfg(windows)]
use cpal::traits::{DeviceTrait,HostTrait,StreamTrait};
use std::{collections::VecDeque,sync::{Arc,Mutex},time::{Duration,Instant}};

struct Block { end:Instant, samples:Vec<i16> }
struct History { blocks:VecDeque<Block>, error:String }
pub struct Audio {
    #[cfg(windows)]
    _stream:cpal::Stream,
    #[cfg(not(windows))]
    _stream:crate::screen_capture::native::AudioStream,
    history:Arc<Mutex<History>>,
    pub rate:u32,
    pub channels:u16,
}
pub struct Snapshot {pub rate:u32,pub channels:u16,pub bytes:Vec<u8>}
fn push<T:Copy>(data:&[T],convert:impl Fn(T)->f32,history:&Mutex<History>,keep:Duration){
    let now=Instant::now();
    let samples=data.iter().map(|sample|(convert(*sample).clamp(-1.,1.)*32767.).round() as i16).collect();
    if let Ok(mut history)=history.lock(){
        history.blocks.push_back(Block{end:now,samples});
        while history.blocks.front().is_some_and(|block|now.saturating_duration_since(block.end)>keep){history.blocks.pop_front();}
    }
}
impl Audio {
    #[cfg(windows)]
    pub fn new(system:bool,seconds:u32)->Result<Self,String>{
        let host=cpal::default_host();
        let device=if system{host.default_output_device()}else{host.default_input_device()}.ok_or("No hay dispositivo de audio disponible")?;
        let config=if system{device.default_output_config()}else{device.default_input_config()}.map_err(|e|e.to_string())?;
        let cfg=crate::video_audio_clock::capture_config(&config);
        if cfg.channels==0||cfg.channels>8||cfg.sample_rate.0>192000{return Err("Formato de audio no admitido para la repetición".into());}
        let history=Arc::new(Mutex::new(History{blocks:VecDeque::new(),error:String::new()}));
        let samples=history.clone();let errors=history.clone();let keep=Duration::from_secs(seconds as u64+4);
        let on_error=move|error:cpal::StreamError|{if let Ok(mut history)=errors.lock(){history.error=error.to_string();}};
        // WASAPI loopback is the same backend used by the normal screen recorder.
        let stream=match config.sample_format(){
            cpal::SampleFormat::F32=>device.build_input_stream(&cfg,move|data:&[f32],_|push(data,|v|v,&samples,keep),on_error,None),
            cpal::SampleFormat::I16=>device.build_input_stream(&cfg,move|data:&[i16],_|push(data,|v|v as f32/32768.,&samples,keep),on_error,None),
            cpal::SampleFormat::U16=>device.build_input_stream(&cfg,move|data:&[u16],_|push(data,|v|(v as f32-32768.)/32768.,&samples,keep),on_error,None),
            cpal::SampleFormat::I32=>device.build_input_stream(&cfg,move|data:&[i32],_|push(data,|v|v as f32/2_147_483_648.,&samples,keep),on_error,None),
            cpal::SampleFormat::F64=>device.build_input_stream(&cfg,move|data:&[f64],_|push(data,|v|v as f32,&samples,keep),on_error,None),
            _=>return Err("Formato de audio no admitido".into()),
        }.map_err(|e|e.to_string())?;
        stream.play().map_err(|e|e.to_string())?;
        Ok(Self{_stream:stream,history,rate:cfg.sample_rate.0,channels:cfg.channels})
    }
    #[cfg(not(windows))]
    pub fn new(system:bool,seconds:u32)->Result<Self,String>{
        let history=Arc::new(Mutex::new(History{blocks:VecDeque::new(),error:String::new()}));
        let target=history.clone();let keep=Duration::from_secs(seconds as u64+4);
        let stream=crate::screen_capture::native::AudioStream::new(system,Box::new(move |end,samples|{
            if let Ok(mut history)=target.lock(){
                history.blocks.push_back(Block{end,samples});
                while history.blocks.front().is_some_and(|block|end.saturating_duration_since(block.end)>keep){history.blocks.pop_front();}
            }
        }))?;
        Ok(Self{_stream:stream,history,rate:48000,channels:2})
    }
    pub fn error(&self)->String{
        #[cfg(not(windows))]
        if let Err(error)=self._stream.error(){return error;}
        self.history.lock().map(|history|history.error.clone()).unwrap_or_else(|_|"Audio ocupado".into())
    }
    pub fn snapshot(&self,start:Instant,end:Instant)->Result<Snapshot,String>{
        let error=self.error();if !error.is_empty(){return Err(error);}
        let history=self.history.lock().map_err(|_|"Audio ocupado")?;
        if !history.error.is_empty(){return Err(history.error.clone());}
        Ok(Snapshot{rate:self.rate,channels:self.channels,bytes:snapshot_bytes(&history.blocks,self.rate,self.channels,start,end)})
    }
}

fn snapshot_bytes(blocks:&VecDeque<Block>,rate:u32,channels:u16,start:Instant,end:Instant)->Vec<u8>{
    let frames=(end.saturating_duration_since(start).as_secs_f64()*rate as f64).round() as usize;
    let total_samples=frames.saturating_mul(channels as usize);
    // Write directly into a single s16le byte buffer instead of building a full Vec<i16>
    // and then allocating a second full Vec<u8> (which doubled peak RAM up to ~232 MB).
    let mut bytes=vec![0u8;total_samples.saturating_mul(2)];
    for block in blocks{
        let duration=Duration::from_secs_f64(block.samples.len() as f64/channels as f64/rate as f64);
        let begin=block.end.checked_sub(duration).unwrap_or(block.end);
        if block.end<=start||begin>=end{continue;}
        let source=if begin<start{(start.duration_since(begin).as_secs_f64()*rate as f64).round() as usize*channels as usize}else{0};
        let target=if begin>start{(begin.duration_since(start).as_secs_f64()*rate as f64).round() as usize*channels as usize}else{0};
        let count=block.samples.len().saturating_sub(source).min(total_samples.saturating_sub(target));
        if count>0{
            let src=&block.samples[source..source+count];
            let dst=&mut bytes[target*2..(target+count)*2];
            #[cfg(target_endian="little")]
            {
                // SAFETY: i16 has no padding bytes and native endianness matches s16le.
                let raw=unsafe{std::slice::from_raw_parts(src.as_ptr().cast::<u8>(),count*2)};
                dst.copy_from_slice(raw);
            }
            #[cfg(not(target_endian="little"))]
            {
                for (sample,out) in src.iter().zip(dst.chunks_exact_mut(2)){
                    out.copy_from_slice(&sample.to_le_bytes());
                }
            }
        }
    }
    bytes
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn audio_history_is_bounded(){
        let history=Mutex::new(History{blocks:VecDeque::from([Block{end:Instant::now()-Duration::from_secs(20),samples:vec![1;10]}]),error:String::new()});
        push(&[0.5f32;4],|v|v,&history,Duration::from_secs(10));
        let history=history.lock().unwrap();assert_eq!(history.blocks.len(),1);assert_eq!(history.blocks[0].samples,vec![16384;4]);
    }
    #[test]fn snapshot_writes_single_little_endian_buffer_with_silence_gaps(){
        let now=Instant::now();
        let start=now-Duration::from_millis(4);
        let blocks=VecDeque::from([
            Block{end:start+Duration::from_millis(2),samples:vec![100,-200,300,-400]},
            Block{end:now,samples:vec![500,-600]},
        ]);
        let bytes=snapshot_bytes(&blocks,1000,2,start,now);
        let expected:Vec<u8>=[100i16,-200,300,-400,0,0,500,-600].into_iter().flat_map(i16::to_le_bytes).collect();
        assert_eq!(bytes,expected);
    }
}
