import SykaColorPicker from './shared/ui/SykaColorPicker';
import ReplaySettings from './ReplaySettings';
import { FolderOpen, RotateCcw, Trash2 } from 'lucide-react';
import {shallowEqual} from './shallow-equal';
import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { native } from './client';
import './screen-recorder.css';
import {useAutoSave,AutoSaveStatus} from './useAutoSave';
import { SettingsSwitch } from './ResourceControls';
import { type CapturePreferences as Preferences, defaultCapturePreferences, VideoAudioSettings } from './CaptureSettings';
import { commandKey, isMac, isWindows, systemName } from './platform';

type Status = { phase: string; seconds: number; path: string; error: string; copied: boolean; notice?: string };
type PendingVideo = { id: string; error: string; bytes: number; modified: number };
const pendingDate = (seconds: number) => seconds ? new Date(seconds * 1000).toLocaleString('es', { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' }) : 'Sin fecha';
const pendingSize = (bytes: number) => bytes >= 1048576 ? `${(bytes / 1048576).toFixed(bytes >= 104857600 ? 0 : 1)} MB` : `${Math.max(1, Math.round(bytes / 1024))} KB`;
export {ScreenOverlay,ScreenSelection,ScreenIndicator} from './ScreenCaptureViews';

export default function ScreenRecorder({compact=false,copyOnly=false}:{compact?:boolean;copyOnly?:boolean}={}) {
  const [windowsShortcuts, setWindowsShortcuts] = useState(false);
  const [preferencesReady,setPreferencesReady]=useState(!native);
  const [preferencesError,setPreferencesError]=useState('');
  const [preferencesAttempt,setPreferencesAttempt]=useState(0);
  const [preferences, setPreferences] = useState<Preferences>(()=>{
    if(compact&&!native)try{return {...defaultCapturePreferences,...JSON.parse(localStorage.getItem('whisperra.preview.screen')||'{}')}}catch{}
    return defaultCapturePreferences
  });
  const autosave=useAutoSave<Preferences>(async p=>{
    if(!native){if(compact)localStorage.setItem('whisperra.preview.screen',JSON.stringify(p));return}
    const saved=await invoke<Preferences>('screen_preferences');
    await invoke('screen_save_preferences',{preferences:{...saved,audio:p.audio,frame_color:p.frame_color,image_auto_copy:p.image_auto_copy}});
  });
  const changePreferences=(p:Preferences)=>{setPreferences(p);autosave.queue(p);};
  const [status, setStatus] = useState<Status>({ phase: 'idle', seconds: 0, path: '', error: '', copied: false });
  const [pending, setPending] = useState<PendingVideo[]>([]);
  const [discarding, setDiscarding] = useState<string | null>(null);
  useEffect(()=>{
    if(!native||copyOnly)return;
    let alive=true;
    const refresh=()=>{if(document.visibilityState==='visible')void invoke<PendingVideo[]>('screen_pending').then(value=>{if(alive&&Array.isArray(value))setPending(value);}).catch(()=>{});};
    refresh();const timer=setInterval(refresh,5000);
    return()=>{alive=false;clearInterval(timer);};
  },[]);
  const [message, setMessage] = useState('');
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!native) return;
    let alive = true;
    setPreferencesReady(false);setPreferencesError('');
    Promise.all([invoke<Preferences>('screen_preferences'),!isWindows?Promise.resolve(false):invoke<boolean>('windows_capture_shortcuts')]).then(([p,keys]) => {
      if(alive){setPreferences({...defaultCapturePreferences,...p});setWindowsShortcuts(keys);setPreferencesReady(true);}
    }).catch(e => { if (alive) setPreferencesError(String(e)); });
    let timer:ReturnType<typeof setTimeout>;
    const refresh = async () => {
      try { if(document.visibilityState==='visible'){const s=await invoke<Status>('screen_status');if(alive)setStatus(previous=>shallowEqual(previous,s)?previous:s);} }
      catch(e){if(alive)setMessage(String(e));}
      finally{if(alive)timer=setTimeout(refresh,500);}
    };
    void refresh();
    return () => { alive = false; clearInterval(timer); };
  }, [preferencesAttempt]);
  const run = async (action: () => Promise<unknown>, success = '') => {
    setBusy(true); setMessage('');
    try { await action(); setMessage(success); } catch (e) { setMessage(String(e)); } finally { setBusy(false); }
  };
  const occupied = !preferencesReady || ['recording', 'paused', 'pausing', 'resuming', 'reframing', 'saving', 'cancelling', 'selecting', 'starting', 'editing'].includes(status.phase);
  const copyControl = <div className="form-row"><label htmlFor="image-auto-copy">Copiar al soltar la selección<span>Va directo al portapapeles, sin abrir el editor.</span></label><SettingsSwitch id="image-auto-copy" label="Copiar al soltar la selección" checked={preferences.image_auto_copy} disabled={occupied||busy} onChange={image_auto_copy=>changePreferences({...preferences,image_auto_copy})}/></div>
  const loadError=preferencesError&&<p className="notice" role="alert">No se pudieron cargar las preferencias: {preferencesError} <button onClick={()=>setPreferencesAttempt(value=>value+1)}>Volver a cargar preferencias</button></p>;
  if(copyOnly)return <div className="swift-group">{loadError}{copyControl}<AutoSaveStatus save={autosave}/></div>
  return <section className="screen-recorder-panel">
    {loadError}
    <>
      <h3>Audio predeterminado</h3>
      <div className="swift-group">
        <div className="swift-row">
          <VideoAudioSettings compact={compact} value={preferences.audio} disabled={occupied||busy} onChange={audio=>changePreferences({...preferences,audio})}/>
        </div>
      </div>
      <h3>Capturas de imagen</h3>
      <div className="swift-group">
        {isWindows && <div className="form-row"><label htmlFor="windows-capture-shortcuts">Impr Pant para Whispera<span>Mientras Whispera está abierto, las capturas de Windows pasan a Ctrl + Alt + Shift + F12.</span></label><SettingsSwitch id="windows-capture-shortcuts" label="Impr Pant para Whispera" checked={windowsShortcuts} disabled={!native||occupied||busy} onChange={enabled=>void run(async()=>{await invoke('save_windows_capture_shortcuts',{enabled});setWindowsShortcuts(enabled);},'Atajos de captura guardados.')}/></div>}
        {!compact&&copyControl}
        <div className="form-row"><label htmlFor="screen-frame-color">Color del recuadro<span>Para capturas y video. Blanco por defecto.</span></label>{compact?<div className="q-colors" role="group" aria-label="Color del recuadro">
          {['#394153','#325e8b','#655299','#246959','#985034','#943d57'].map((color,i)=><button key={color} style={{backgroundColor:color}} aria-label={['Grafito','Azul','Violeta','Verde','Naranja','Rosa'][i]} aria-pressed={preferences.frame_color===color} disabled={occupied||busy} onClick={()=>changePreferences({...preferences,frame_color:color})}/>)}
          <SykaColorPicker id="screen-frame-color" label="Otro color" value={preferences.frame_color} disabled={occupied||busy} onChange={frame_color=>changePreferences({...preferences,frame_color})}/>
          </div>:<input id="screen-frame-color" type="color" value={preferences.frame_color} disabled={occupied||busy} onChange={e=>changePreferences({...preferences,frame_color:e.target.value})}/>}</div>
      </div>
      {(!compact||autosave.error)&&<AutoSaveStatus save={autosave}/>}
      {!compact&&<p className="muted-note">Seleccioná el área y grabá. Al detener, el video queda en el portapapeles para pegar con {commandKey}+V en aplicaciones que admitan archivos. Se conserva una copia temporal en esta computadora.</p>}
    </>
    {!compact&&<><div className="screen-record-actions">
      <button disabled={!native || busy || occupied} onClick={() => void run(() => invoke('screen_select'))}>Seleccionar área y grabar</button>
      <button disabled={!native||busy||(occupied&&!['recording','paused'].includes(status.phase))} onClick={()=>void run(()=>invoke('screen_select_image'))}>Capturar imagen</button>
      {status.phase === 'recording' && <p role="status">Grabando. Pulsá otra vez tu atajo para terminar.</p>}
      {status.phase === 'selecting' && <p role="status">Seleccioná el área. Escape cancela.</p>}
      {status.phase === 'saving' && <p role="status">Preparando video para pegar…</p>}
    </div>
    <p className="capture-shortcuts">Deshacer <kbd>{commandKey}+Z</kbd> · Rehacer <kbd>{commandKey}+Shift+Z</kbd> · Alinear trazos <kbd>Shift</kbd></p></>}

    {status.path && !occupied && <div className="screen-result"><p>{status.copied ? `Video copiado. Pegalo con ${commandKey}+V.` : 'Video disponible. Podés volver a copiarlo.'}</p><button onClick={() => void run(() => invoke('screen_copy'), 'Video copiado para pegar.')}>Copiar video</button><button onClick={() => void run(() => invoke('screen_reveal'))}>Ver archivo temporal</button></div>}
    {(message || status.error) && <p role="status" className="notice">{message || status.error}</p>}
    {pending.length>0&&<section className="pending-videos" aria-label="Videos pendientes de recuperación">
      <h3>Videos pendientes de recuperación</h3>
      <ul>{pending.map(item=><li key={item.id}>
        <div className="pending-video-text"><strong>{pendingDate(item.modified)}<span>{pendingSize(item.bytes)}</span></strong><p>{item.error}</p></div>
        <div className="pending-video-actions">
          <button disabled={busy} title="Arma el video con los originales, lo copia y lo agrega a la biblioteca con su transcripción" onClick={()=>void run(async()=>{await invoke('screen_pending_recover',{id:item.id});setPending(list=>list.filter(entry=>entry.id!==item.id));},'Video recuperado y copiado. Ya está en la biblioteca.')}><RotateCcw size={16}/>Recuperar</button>
          <button className="icon-button" disabled={busy} aria-label="Ver originales" title="Ver originales conservados" onClick={()=>void run(()=>invoke('screen_pending_reveal',{id:item.id}))}><FolderOpen size={16}/></button>
          {discarding===item.id
            ? <button className="pending-video-confirm" disabled={busy} autoFocus onBlur={()=>setDiscarding(null)} onClick={()=>{setDiscarding(null);void run(async()=>{await invoke('screen_pending_discard',{id:item.id});setPending(list=>list.filter(entry=>entry.id!==item.id));},'Grabación descartada.');}}>Borrar originales</button>
            : <button className="icon-button" disabled={busy} aria-label="Descartar" title="Descartar: borra los originales de esta grabación" onClick={()=>setDiscarding(item.id)}><Trash2 size={16}/></button>}
        </div>
      </li>)}</ul>
    </section>}
    {(!compact||native)&&<ReplaySettings/>}
    {!native && <p>La captura de pantalla requiere la aplicación de {systemName}.</p>}
  </section>;
}
