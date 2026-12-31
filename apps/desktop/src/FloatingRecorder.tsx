import { Suspense, lazy, useEffect, useRef, useState, type CSSProperties, type MouseEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { MotionConfig } from 'motion/react';
import { Mic, Copy, Check } from 'lucide-react';
import ControlledFolder from './ControlledFolder';
import IndicatorArtwork from './IndicatorArtwork';
import FolderControls from './FolderControls';
import DictationPill from './DictationPill';
import RecorderNotice from './RecorderNotice';
import { artworkOf } from './artwork-models';
const RealisticFolder = lazy(() => import('./RealisticFolder'));
import { native, readSettings, type Settings } from './client';
import { contrastInk } from './palette';
import './floating-recorder.css';
import {shallowEqual} from './shallow-equal';
import {visiblePoll} from './visible-poll';

type State = { phase: string; level: number; session: string; seconds: number; error: string; text: string; muted: boolean; progress: string };
const labels: Record<string, string> = { idle: 'Listo', recording: 'Grabando', paused: 'En pausa', processing: 'Transcribiendo', ready: 'Audio guardado', done: 'Transcripción lista', error: 'Revisar audio' };
const RECORDER_SETTINGS_CACHE = 'whispera.recorder.settings.v1';

function recorderRects(expanded: boolean) {
  const back = expanded && document.querySelector('[data-hit="folder-back"]');
  const selector = '[data-hit], .glass-control:not([disabled]), .float-actions button, .float-error, .float-cancel';
  const rects = Array.from(document.querySelectorAll(back ? selector : selector + ', [data-slot="folder-card"]'))
    .filter(el => !back || el.getAttribute('data-hit') !== 'folder-front')
    .map(el => el.getBoundingClientRect())
    .filter(r => r.width > 0 && r.height > 0)
    .map(({x, y, width, height}) => ({x, y, width, height}));
  if (back) {
    // SetWindowRgn clips paint too. Anchor to the stationary 321x270 back so both
    // CSS scales apply, including when ControlledFolder is the realistic fallback.
    const {x, y, width} = back.getBoundingClientRect();
    const unit = width / 321;
    // Card centers reach (160.5 +/- 70, 135 - 180). Allow 20% spring
    // overshoot and a rotated 164x214 sheet (half-extents < 120x135).
    rects.push({x: x - 36*unit, y: y - 220*unit, width: 393*unit, height: 225*unit});
    // The 241px flap also cycles in processing. Perspective (800px) widens
    // its top edge as it tilts to 55 degrees, plus spring overshoot.
    rects.push({x: x - 65*unit, y, width: 451*unit, height: 276*unit});
  }
  return rects;
}

function readCachedSettings(): Settings | undefined {
  try {
    const raw = localStorage.getItem(RECORDER_SETTINGS_CACHE);
    return raw ? (JSON.parse(raw) as Settings) : undefined;
  } catch {
    return undefined;
  }
}
function cacheSettings(value: Settings) {
  try { localStorage.setItem(RECORDER_SETTINGS_CACHE, JSON.stringify(value)); } catch {}
}
export default function FloatingRecorder() {
  const [state, setState] = useState<State>({ phase: 'idle', session: '', level: 0, seconds: 0, error: '', text: '', muted: false, progress: '' });
  const [settings, setSettings] = useState<Settings | undefined>(readCachedSettings);
  const [step, setStep] = useState(0);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [copied, setCopied] = useState(false);
  const syncRegionRef = useRef<((withSettle?: boolean) => void) | null>(null);
  const scale = settings?.recorderScale ?? .85;
  useEffect(() => { if(native) void invoke('recorder_size',{scale}).catch(e=>setError(String(e))); },[scale]);
  useEffect(() => {
    if(!native)return;
    let pending=false; let disposed=false; let previous=''; let dirty=false; let last=0;
    let timer:ReturnType<typeof setTimeout>|undefined;
    let expanded=false;
    let release:ReturnType<typeof setTimeout>|undefined;
    // Follow the spring animation of the controls (they slide out of the folder) for a short
    // burst, so the Win32 region never freezes mid-flight and clips a button. Identical shapes
    // are skipped before IPC, and nothing runs once the burst ends.
    let burstTimer:ReturnType<typeof setTimeout>|undefined;
    let burstUntil=0;
    const clearTimers=()=>{
      clearTimeout(timer); timer=undefined;
      clearTimeout(burstTimer); burstTimer=undefined;
    };
    const refresh=async()=>{
      timer=undefined;
      if(disposed||document.hidden)return;
      if(pending){dirty=true;return;}
      dirty=false; last=performance.now();
      const rects=recorderRects(expanded);
      const signature=JSON.stringify(rects.map(r=>[r.x,r.y,r.width,r.height].map(Math.round)));
      if(signature===previous||!rects.length)return;
      pending=true;
      try{await invoke('recorder_region',{rects});previous=signature;}
      catch(e){if(!disposed)setError(String(e));}
      finally{pending=false;if(dirty)schedule();}
    };
    const schedule=()=>{
      if(disposed||document.hidden||timer!==undefined)return;
      timer=setTimeout(refresh,Math.max(0,50-(performance.now()-last)));
    };
    const trigger=(withSettle=false)=>{
      if(disposed)return;
      if(document.hidden){previous='';clearTimers();return;}
      const active=root.matches('[data-phase="recording"], [data-phase="paused"], [data-phase="processing"]');
      if(active){
        clearTimeout(release); release=undefined;
      }else if(expanded && release===undefined){
        // Keep the envelope while the cards spring back into the folder.
        release=setTimeout(()=>{release=undefined;expanded=false;schedule();},1200);
      }
      if(active && !expanded){
        expanded=true;
        clearTimeout(timer);
        void refresh();
      }else schedule();
      if(withSettle){
        burstUntil=performance.now()+1200;
        if(burstTimer===undefined)burstTimer=setTimeout(tick,60);
      }
    };
    const tick=()=>{
      burstTimer=undefined;
      if(disposed||document.hidden)return;
      schedule();
      if(performance.now()<burstUntil)burstTimer=setTimeout(tick,60);
    };
    const shown=()=>{previous='';trigger(true);};
    const root=document.querySelector('.floating-recorder')!;
    let observedRig:Element|null=null;
    const styleObserver=new MutationObserver(()=>trigger(false));
    styleObserver.observe(root,{attributes:true,attributeFilter:['style']});
    const attachRig=()=>{
      const rig=root.querySelector('.float-rig');
      if(rig&&rig!==observedRig){
        observedRig=rig;
        styleObserver.observe(rig,{attributes:true,attributeFilter:['style']});
      }
    };
    attachRig();
    // Observe structural/state changes only (never subtree `style`, which Framer Motion mutates at 60 fps).
    const observer=new MutationObserver(() => {
      attachRig();
      // Pill bounds are set before the transform starts, no per-frame IPC.
      trigger(!root.querySelector('.dictation-rig'));
    });
    observer.observe(root,{subtree:true,childList:true,attributes:true,attributeFilter:['class','disabled','data-width','data-phase','data-open','data-placement','data-artwork']});
    const resize=new ResizeObserver(()=>trigger(false));resize.observe(root);
    const onResize=()=>trigger(false);
    const onVisibility=()=>trigger(true);
    window.addEventListener('resize',onResize);document.addEventListener('visibilitychange',onVisibility);
    syncRegionRef.current=trigger;
    trigger(true);
    const unlistenShown=listen('recorder-shown',shown).catch(()=>undefined);
    return()=>{
      disposed=true;syncRegionRef.current=null;clearTimers();clearTimeout(release);
      observer.disconnect();styleObserver.disconnect();resize.disconnect();
      window.removeEventListener('resize',onResize);document.removeEventListener('visibilitychange',onVisibility);
      void unlistenShown.then(off=>off?.());
    };
  },[]);
  useEffect(() => {
    syncRegionRef.current?.(true);
  }, [state.phase, open, scale, settings?.placement, settings?.dictationArtwork, Boolean(error || state.error)]);
  const recording = ['recording', 'paused'].includes(state.phase);
  const active = recording || state.phase === 'processing';
  // Nothing shown in a webview without native menus: no Actualizar / Guardar como / Imprimir.
  useEffect(() => {
    const block = (event: Event) => event.preventDefault();
    document.addEventListener('contextmenu', block);
    return () => document.removeEventListener('contextmenu', block);
  }, []);
  useEffect(() => {
    let disposed = false; let refreshed = 0; let phase = 'idle';
    // A window created by the first dictation has nothing cached and draws nothing without settings.
    let loaded = readCachedSettings() !== undefined;
    const active = () => phase === 'recording' || phase === 'paused' || phase === 'processing';
    async function poll() {
      try {
        if (native) { const value = await invoke<State>('recording_state'); phase = value.phase; if (!disposed) setState(previous=>shallowEqual(previous,value)?previous:value); }
        // Settings only change from Configuración: never re-read them every tick while dictating.
        if (!loaded || (!active() && Date.now() - refreshed > 1500)) { const value = await readSettings(); if (!disposed) { cacheSettings(value); setSettings(previous=>shallowEqual(previous,value)?previous:value); } refreshed = Date.now(); loaded = true; }
      } catch (e) { if (!disposed) setError(String(e)); }
    }
    // Fast ticks only while the timer/progress is moving; Rust pushes every phase change
    // ('recording-changed'), so at rest a slow fallback is enough.
    const stop=visiblePoll(poll,()=>phase==='recording'?100:active()?250:5000);
    const unlisten=native?listen('recording-changed',()=>stop.kick()).catch(()=>undefined):Promise.resolve(undefined);
    const unlistenShown=native?listen('recorder-shown',()=>{refreshed=0;stop.kick();}).catch(()=>undefined):Promise.resolve(undefined);
    const unlistenSettings=native?listen('settings-changed',()=>{refreshed=0;void readSettings().then(value=>{if(!disposed){cacheSettings(value);setSettings(previous=>shallowEqual(previous,value)?previous:value);refreshed=Date.now();}}).catch(()=>{});}).catch(()=>undefined):Promise.resolve(undefined);
    return () => { disposed = true;stop();void unlisten.then(off=>off?.());void unlistenShown.then(off=>off?.());void unlistenSettings.then(off=>off?.()); };
  }, []);
  useEffect(() => {
    if (state.phase !== 'recording' && state.phase !== 'processing') return;
    const timer = setInterval(() => {if(!document.hidden)setStep(s => s + 1);}, state.phase === 'processing' ? 1200 : 650);
    return () => clearInterval(timer);
  }, [state.phase]);
  useEffect(() => {
    if (!recording) { setOpen(false); return; }
    const timer = setTimeout(() => setOpen(true), 40); return () => clearTimeout(timer);
  }, [recording]);
  useEffect(() => setCopied(false), [state.text]);
  async function run(command: string, args?: Record<string, unknown>) {
    if (busy) return false;
    setBusy(true); setError('');
    try { await invoke(command, args); return true; }
    catch (e) { setError(String(e)); return false; }
    finally { setBusy(false); }
  }
  function drag(e: MouseEvent) {
    if (!native || e.button !== 0 || (e.target as Element).closest('button, a, input')) return;
    e.preventDefault(); void getCurrentWindow().startDragging().catch(e => setError(String(e)));
  }
  // Closes the notice: Rust clears the error and hides the recorder.
  function dismiss() {
    setError('');
    if (native) void invoke('recording_action', { action: 'dismiss' }).catch(e => setError(String(e)));
  }
  const shownError = error || state.error;
  const notice = shownError ? <RecorderNotice message={shownError} onDismiss={dismiss} onDetails={() => void run('open_recording_details')} /> : null;
  const pill = settings !== undefined && artworkOf(settings) === 'pill';
  const color = settings ? (settings.dictationArtwork==='metallic'?(settings.metallicColor??'#ffffff'):(settings.color??'#1c1c1e')) : '#1c1c1e';
  const visual = recording ? 'hover' : state.phase === 'processing' ? (step % 2 ? 'open' : 'rest') : 'rest';
  const time = `${Math.floor(state.seconds / 60).toString().padStart(2, '0')}:${Math.floor(state.seconds % 60).toString().padStart(2, '0')}`;
  return <main className="floating-recorder" data-phase={state.phase} aria-label="Grabadora flotante" style={{ transform: `scale(${scale})`, transformOrigin: 'top left', '--folder-color': color, '--folder-ink': contrastInk(color), '--metallic-ink':(settings?.metallicOriginal??true)?'#f4f4f6':contrastInk(color) } as CSSProperties}>
    {pill ? <DictationPill session={state.session} phase={state.phase} text={active ? state.text : ''} level={state.level}
      time={time} muted={state.muted} busy={busy} notice={notice} scale={scale} accent={settings.artworkColors?.pill ?? ''} onDrag={drag}
      onAction={action => void run('recording_action', { action })} />
      : settings && <MotionConfig reducedMotion="user"><div className="float-rig" data-artwork={settings.dictationArtwork??'original'} onMouseDown={drag}>
      {settings.dictationArtwork==='realistic'?<Suspense fallback={<ControlledFolder color="black" customColor={color} visualState={visual} recordingStep={recording ? step : undefined} pattern={settings.pattern ?? 'wave'} size="md" />}><RealisticFolder color={settings.artworkColors?.realistic} time={time} mode={recording?'listening':state.phase==='processing'?'transcribing':state.phase==='done'?'complete':'idle'} fallback={<ControlledFolder color="black" customColor={color} visualState={visual} recordingStep={recording ? step : undefined} pattern={settings.pattern ?? 'wave'} size="md" />}/></Suspense>:settings.dictationArtwork==='metallic'?<IndicatorArtwork kind="folder" original={settings.metallicOriginal??true} color={color} active={state.phase==='recording'||state.phase==='processing'}/>:<ControlledFolder color="black" customColor={color} visualState={visual} recordingStep={recording ? step : undefined} pattern={settings.pattern ?? 'wave'} size="md" />}
      <FolderControls color="black" customColor={color} open={open} placement={settings.placement ?? 'right'} muted={state.muted} paused={state.phase === 'paused'} onMute={() => void run('recording_action', { action: 'mute' })} onPause={() => void run('recording_action', { action: 'pause' })} onStop={() => void run('recording_action', { action: 'stop' })} />
      <div className="float-readout"><span role="status" title={state.progress || labels[state.phase]}><i data-phase={state.phase} />{labels[state.phase]}</span><output aria-label="Tiempo grabado">{time}</output></div>
      <div className="float-actions">
        {!recording && state.phase !== 'processing' && <button aria-label="Grabar" title="Grabar" disabled={busy || !native} onClick={() => run('recording_action', { action: 'start' })}><Mic /></button>}
        {state.phase === 'done' && <button aria-label="Copiar transcripción" title={copied ? 'Copiado' : 'Copiar transcripción'} onClick={async () => { if (await run('copy_recording')) setCopied(true); }}>{copied ? <Check /> : <Copy />}</button>}
      </div>
      {notice}
    </div></MotionConfig>}
  </main>;
}
