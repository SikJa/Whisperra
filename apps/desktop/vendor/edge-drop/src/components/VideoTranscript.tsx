import { memo, useEffect, useState } from 'react';
import { RotateCcw, Copy, Check, AudioLines } from 'lucide-react';
type Transcript = {status:string;text:string;error:string;cues?:unknown[];timing_complete?:boolean;timing_approximate?:boolean};
function VideoTranscript({path}:{path:string}) {
  const [value,setValue]=useState<Transcript>();
  const [message,setMessage]=useState('');
  const [revision,setRevision]=useState(0);
  useEffect(()=>{
    let active=true;let timer:ReturnType<typeof setTimeout>;let misses=0;
    const refresh=async()=>{
      try {const next=await (window as any).__TAURI_INTERNALS__?.invoke('video_transcript_action',{path,action:'status'});if(active)setValue(prev=>prev&&next&&prev.status===next.status&&prev.text===next.text&&prev.error===next.error&&prev.timing_complete===next.timing_complete&&prev.timing_approximate===next.timing_approximate?prev:next);if(next?.status==='ready'||next?.status==='error')return;if(!next?.status&&++misses>=3)return;}
      catch { if (++misses >= 3) return; }
      if(active)timer=setTimeout(refresh,2500);
    };
    void refresh();return()=>{active=false;clearTimeout(timer);};
  },[path,revision]);
  useEffect(() => {
    if (message !== 'Texto copiado') return;
    const timer = setTimeout(() => setMessage(''), 1700);
    return () => clearTimeout(timer);
  }, [message]);
  // Videos recorded without transcription come back with an empty status.
  const transcribe = async () => {
    setMessage('');
    try {
      await (window as any).__TAURI_INTERNALS__.invoke('video_transcript_action',{path,action:'transcribe'});
      setRevision(r=>r+1);
    } catch (e) { setMessage(String(e)); }
  };
  if(!value)return null;
  if(!value.status)return <section className="wr-transcript is-empty" aria-label="Transcripción del video">
    <header>
      <strong>Sin transcripción</strong>
      <button type="button" onClick={()=>void transcribe()}><AudioLines size={14}/>Transcribir</button>
    </header>
    {message && <p role="status">{message}</p>}
  </section>;
  const copiedAlready = message === 'Texto copiado';
  const copy = async () => {
    setMessage('');
    try {
      await (window as any).__TAURI_INTERNALS__.invoke('video_transcript_action',{path,action:'copy'});
      setMessage('Texto copiado');
    } catch (e) { setMessage(String(e)); }
  };
  const retry = async () => {
    setMessage('');
    try {
      // Retry resumes failed parts; when there is nothing to resume, start over.
      try { await (window as any).__TAURI_INTERNALS__.invoke('video_transcript_action',{path,action:'retry'}); }
      catch { await (window as any).__TAURI_INTERNALS__.invoke('video_transcript_action',{path,action:'transcribe'}); }
      setRevision(r=>r+1);
    } catch (e) { setMessage(String(e)); }
  };
  const ready = value.status === 'ready';
  const hasText = ready && !!value.text.trim();
  const failed = value.status === 'error';

  return <section className="wr-transcript" aria-label="Transcripción del video">
    <header>
      <strong>{ready ? 'Transcripción' : failed ? 'Error de transcripción' : 'Transcribiendo…'}</strong>

      {hasText && <button type="button" className="wr-copy" aria-label="Copiar texto" title={copiedAlready ? message : 'Copiar texto'} onClick={()=>void copy()}>
        {copiedAlready ? <Check size={16}/> : <Copy size={16}/>}
      </button>}
      {failed && <button onClick={()=>void retry()}><RotateCcw size={14}/>Reintentar</button>}
    </header>
    {hasText && <div role="region" aria-label="Texto del video" tabIndex={0}>{value.text}</div>}
    {ready && !hasText && <p>Sin voz detectada</p>}
    {hasText && value.timing_approximate && <small>Tiempos aproximados según las pausas del audio.</small>}
    {hasText && value.timing_complete === false && <small>El texto no tiene marcas de tiempo completas.</small>}
    {failed && <p role="alert">{value.error}</p>}
    {message && <p hidden={copiedAlready} role="status">{message}</p>}
  </section>;
}
export default memo(VideoTranscript);
