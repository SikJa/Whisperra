import {lazy,Suspense,useEffect,useRef,useState} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {emitTo,type UnlistenFn} from '@tauri-apps/api/event';
import {Monitor} from 'lucide-react';
import type {Settings} from './client';
import {listenCapture as listen} from './capture-events';
import {showWhenReady} from './screen-ready';
import CaptureFrame from './CaptureFrame';
import EditableCaptureFrame,{type CaptureContext} from './EditableCaptureFrame';
import {commandKey,isMac} from './platform';
import MonitorPicker,{type MonitorInfo} from './MonitorPicker';
import './screen-recorder.css';
import {frozenImageType} from './frozen-image';

const LazyScreenInk = lazy(() => import('./ScreenEditor').then(m => ({ default: m.ScreenInk })));

type Appearance = Pick<Settings,'color'|'pattern'|'recorderScale'> & {frameColor:string};
type Status = { phase: string; seconds: number; path: string; error: string; copied: boolean; notice?: string };
type Point = { x: number; y: number };
type Rect = { x:number; y:number; width:number; height:number };
type Stage = { rect:Rect; kind:'video'|'image' };
export function ScreenOverlay() {
  const [kind,setKind] = useState<'video'|'image'>('video');
  const [stage,setStage] = useState<Stage>();
  const [editor,setEditor]=useState<CaptureContext>();
  const [epoch,setEpoch] = useState(0);
  const [initialized,setInitialized] = useState(false);
  const [frameColor,setFrameColor] = useState('#ffffff');
  const [snapshot,setSnapshot] = useState<string>();
  useEffect(()=>{
    let alive=true; let imageUrl:string|undefined; let resetId=0; const off:UnlistenFn[]=[];
    const reset=async(mode:'video'|'image')=>{
      const id=++resetId;
      try {
      const [appearance,bytes]=await Promise.all([
        invoke<Appearance>('screen_appearance'),
        // Windows already renders ScreenFrozen below this transparent selector.
        // Native readiness waits for that layer before showing us. Avoid a second
        // full-monitor transfer/decode; retain the existing macOS path unchanged.
        mode==='image'&&isMac?invoke<ArrayBuffer>('screen_selection_image'):Promise.resolve(undefined),
      ]);
      if(!alive||id!==resetId)return;
      if(imageUrl)URL.revokeObjectURL(imageUrl);
      imageUrl=bytes&&bytes.byteLength?URL.createObjectURL(new Blob([bytes],{type:frozenImageType(bytes)})):undefined;
      if(imageUrl){const image=new Image();image.src=imageUrl;await image.decode();}
      if(!alive||id!==resetId)return;
      setSnapshot(imageUrl);setFrameColor(appearance.frameColor??'#ffffff');setStage(undefined);setEditor(undefined);setKind(mode);setEpoch(v=>v+1);setInitialized(true);
      await showWhenReady('screen_overlay_ready',undefined,()=>alive&&id===resetId);
      } catch (error) {
        if(!alive||id!==resetId)return;
        if(imageUrl)URL.revokeObjectURL(imageUrl);
        imageUrl=undefined;setSnapshot(undefined);setInitialized(false);
        console.error('Capture selector initialization failed',error);
        await invoke('screen_cancel_selection').catch(()=>{});
      }
    };
    void(async()=>{
      for(const promise of [listen('screen-hide',()=>{++resetId;if(imageUrl)URL.revokeObjectURL(imageUrl);imageUrl=undefined;if(alive){setSnapshot(undefined);setStage(undefined);setEditor(undefined);setInitialized(false);}}),listen<'video'|'image'>('screen-reset',e=>void reset(e.payload)),listen<Stage>('screen-stage',e=>{if(alive)setStage(e.payload);}),listen<CaptureContext|null>('screen-editor-reset',e=>{if(alive){setEditor(e.payload??undefined);
        // A video area chosen in the native selector attaches this window directly as its
        // frame; a selector reset still loading must not clear it afterwards.
        if(e.payload){++resetId;setInitialized(true);}
        if(e.payload&&imageUrl){URL.revokeObjectURL(imageUrl);imageUrl=undefined;setSnapshot(undefined);}}})]){
        const remove=await promise;if(!alive)remove();else off.push(remove);
      }
      // Preloaded windows only register listeners; no hidden rendering/polling loop.
      const phase=alive?(await invoke<Status>('screen_status')).phase:'';
      if(alive&&phase==='selecting')
        await reset(await invoke<'video'|'image'>('screen_selection_kind'));
      else if(alive){
        // Created while the native selector was open: the frame/ink context may predate our listeners.
        const context=await invoke<CaptureContext|null>('screen_editor_context');
        const {getCurrentWindow}=await import('@tauri-apps/api/window');
        if(alive&&context?.rect&&context.source_label===getCurrentWindow().label){setEditor(context);setInitialized(true);}
      }
    })().catch(()=>{});
    return()=>{alive=false;if(imageUrl)URL.revokeObjectURL(imageUrl);off.forEach(remove=>remove());};
  },[]);
  return !initialized ? null : editor?.rect ? (
    editor.embedded_ink === false
      ? <Suspense fallback={null}><LazyScreenInk context={editor}/></Suspense>
      : <>
          {editor.embedded_ink && <Suspense fallback={null}><LazyScreenInk context={editor} embedded /></Suspense>}
          <EditableCaptureFrame context={editor}/>
        </>
  ) : stage ? <ScreenIndicator rect={stage.rect} kind={stage.kind}/> : <ScreenSelection key={epoch} kind={kind} frameColor={frameColor} snapshot={snapshot}/>;
}
export function ScreenSelection({kind='video',frameColor='#ffffff',snapshot,onPreparing}:{kind?:'video'|'image';frameColor?:string;snapshot?:string;onPreparing?:(rect:Rect)=>void}={}) {
  const [origin, setOrigin] = useState<Point>();
  const [end, setEnd] = useState<Point>();
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [countdown, setCountdown] = useState<number | null>(null);
  const countdownTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const [monitors,setMonitors]=useState<MonitorInfo[]>([]);
  // Selector windows are labelled screen-select-N: N is the monitor under this overlay.
  const [current,setCurrent]=useState<number|null>(null);
  useEffect(()=>{if(!("__TAURI_INTERNALS__" in window))return;void import('@tauri-apps/api/window').then(({getCurrentWindow})=>{const match=/-select-(\d+)$/.exec(getCurrentWindow().label);setCurrent(match?Number(match[1]):null);}).catch(()=>{});},[]);
  useEffect(()=>()=>{clearTimeout(countdownTimer.current);},[]);
  const runCountdown = (onDone: () => Promise<void>) => {
    setBusy(true);
    clearTimeout(countdownTimer.current);
    setCountdown(3);
    let step = 3;
    const tick = () => {
      step -= 1;
      if (step > 0) {
        setCountdown(step);
        countdownTimer.current = setTimeout(tick, 500);
      } else {
        setCountdown(null);
        void onDone();
      }
    };
    countdownTimer.current = setTimeout(tick, 500);
  };
  const pickMonitor=(index:number)=>{
    if(busy)return;
    runCountdown(async()=>{
      try{await invoke('screen_start_monitor',{index});}catch(e){setError(String(e));setBusy(false);}
    });
  };
  useEffect(()=>{let alive=true;if(kind==='video')void invoke<typeof monitors>('screen_monitors').then(value=>{if(alive&&Array.isArray(value))setMonitors(value);}).catch(e=>{if(alive)setError(String(e));});return()=>{alive=false;};},[kind]);
  const anchor = useRef<Point | undefined>(undefined);
  const tilePress = useRef<number | null>(null);
  const pendingEnd = useRef<Point | undefined>(undefined), moveFrame = useRef(0);
  useEffect(()=>()=>cancelAnimationFrame(moveFrame.current),[]);
  const boundedPoint=(x:number,y:number):Point=>({x:Math.max(0,Math.min(innerWidth,x)),y:Math.max(0,Math.min(innerHeight,y))});
  const interruptSelection=()=>{
    if(!anchor.current)return;
    anchor.current=undefined;setOrigin(undefined);setEnd(undefined);
  };
  const cancel = () => {
    clearTimeout(countdownTimer.current);
    setCountdown(null);
    return invoke('screen_cancel_selection').catch(e => setError(String(e)));
  };
  useEffect(() => {
    const listener = (e: KeyboardEvent) => {
      if (e.key === 'Escape') void cancel();
      if((e.ctrlKey || (isMac && e.metaKey)) && e.key.toLowerCase()==='z'){e.preventDefault();anchor.current=undefined;setOrigin(undefined);setEnd(undefined);}
      if((e.ctrlKey || (isMac && e.metaKey)) && e.key.toLowerCase()==='a'){
        e.preventDefault();void beginCapture({x:0,y:0,width:innerWidth,height:innerHeight});
      }
    };
    window.addEventListener('keydown', listener);
    return () => window.removeEventListener('keydown', listener);
  }, []);
  const rect = origin && end ? { x: Math.min(origin.x, end.x), y: Math.min(origin.y, end.y), width: Math.abs(end.x - origin.x), height: Math.abs(end.y - origin.y) } : undefined;
  // On Windows the frozen desktop below draws the dim for the whole capture: one window owns it
  // from the first drag to the editor, so releasing never hands it over (a visible blink).
  const frozenDim=kind==='image'&&!snapshot;
  useEffect(()=>{
    if(!frozenDim||!('__TAURI_INTERNALS__' in window))return;
    void import('@tauri-apps/api/window').then(({getCurrentWindow})=>emitTo(getCurrentWindow().label.replace('-select-','-freeze-'),'screen-frozen-dim',rect?{...rect,moving:!busy}:null)).catch(()=>{});
  },[frozenDim,rect?.x,rect?.y,rect?.width,rect?.height,busy]);
  const beginCapture=async(rect:Rect)=>{
    if(busy)return;
    const startNow = async () => {
      onPreparing?.(rect);
      await new Promise(requestAnimationFrame);await new Promise(requestAnimationFrame);
      try{await invoke('screen_start',{rect});}catch(e){setError(String(e));setBusy(false);}
    };
    if (kind === 'video') {
      runCountdown(startNow);
    } else {
      setBusy(true);
      await startNow();
    }
  };
  return <div className="screen-selection" style={snapshot?{backgroundImage:`url("${snapshot}")`,backgroundSize:'100% 100%'}:undefined} data-frozen={!!snapshot} data-has-selection={!!rect} onPointerDown={e => {
    const target=e.target as HTMLElement,tile=target.closest<HTMLElement>('.monitor-tile');
    if (busy || e.button !== 0 || (!tile && target.closest('button'))) return;
    // A screen tile is clicked to record that screen, but dragging from it still selects an area.
    tilePress.current=tile?Number(tile.dataset.index):null;
    e.currentTarget.setPointerCapture(e.pointerId);
    anchor.current = boundedPoint(e.clientX,e.clientY); setOrigin(anchor.current); setEnd(anchor.current); setError('');
    // Frame pacing while dragging, reported on release (see screen_selection_frames).
    const gaps:number[]=[];let last=performance.now();const pace=(now:number)=>{gaps.push(now-last);last=now;if(anchor.current)requestAnimationFrame(pace);else if(gaps.length>4){gaps.sort((x,y)=>x-y);void invoke('screen_selection_frames',{frames:gaps.length,p95:gaps[Math.floor(gaps.length*.95)],max:gaps[gaps.length-1]}).catch(()=>{});}};requestAnimationFrame(pace);
  }} onPointerMove={e => {
    if (!anchor.current || busy) return;
    // A fast mouse reports hundreds of moves per second; render (and dim the frozen desktop) once per frame.
    pendingEnd.current=boundedPoint(e.clientX,e.clientY);
    if(!moveFrame.current)moveFrame.current=requestAnimationFrame(()=>{moveFrame.current=0;if(anchor.current&&pendingEnd.current)setEnd(pendingEnd.current);});
  }} onPointerUp={async e => {
    const start = anchor.current; anchor.current = undefined;
    if (!start || busy) return;
    const end=boundedPoint(e.clientX,e.clientY);
    const pressed=tilePress.current;tilePress.current=null;
    if(pressed!==null&&Math.max(Math.abs(end.x-start.x),Math.abs(end.y-start.y))<6){setOrigin(undefined);setEnd(undefined);pickMonitor(pressed);return;}
    const rect = { x: Math.min(start.x, end.x), y: Math.min(start.y, end.y), width: Math.abs(end.x - start.x), height: Math.abs(end.y - start.y) };
    if (rect.width < 16 || rect.height < 16) { setError('Seleccioná un área más grande.'); return; }
    await beginCapture(rect);
  }} onPointerCancel={interruptSelection} onLostPointerCapture={interruptSelection} onContextMenu={e => { e.preventDefault(); void cancel(); }}>
    {countdown !== null && (
      <div className="screen-countdown-backdrop" onClick={() => void cancel()}>
        <div className="screen-countdown-card" aria-live="assertive">
          <span key={countdown} className="screen-countdown-num">{countdown}</span>
          <small>Esc</small>
        </div>
      </div>
    )}
    {countdown === null && kind==='video'&&!(rect&&(rect.width>5||rect.height>5))&&<MonitorPicker monitors={monitors} current={current} busy={busy} onPick={pickMonitor}/>}
    {rect && <CaptureFrame className="screen-selection-rect" image={kind==='image'} dragging={!frozenDim} width={rect.width} height={rect.height} color={frameColor} style={{left:rect.x,top:rect.y}}>
      {rect.width >= 8 && rect.height >= 8 && (
        <div className="screen-selection-badge" style={{ top: rect.y >= 34 ? -32 : 8, left: 8 }}>
          {kind === 'image' ? 'Captura' : 'Área'} · {Math.round(rect.width)} × {Math.round(rect.height)}
        </div>
      )}
    </CaptureFrame>}
    {countdown === null && (kind==='image' || busy || !!error || !!(rect && (rect.width > 5 || rect.height > 5)) || monitors.length === 0) && <div className="screen-selection-help" data-dragging={!!(rect && (rect.width > 5 || rect.height > 5))} role="status">
      <span>{busy ? 'Preparando…' : error || (kind==='image'?'Arrastrá para capturar':'Arrastrá para área')}</span>
      <kbd>{commandKey}+A</kbd>
      <kbd>Esc</kbd>
    </div>}
  </div>;
}

export function ScreenIndicator({rect:area,kind='video'}:{rect?:Rect;kind?:'video'|'image'}={}) {
  const query = new URLSearchParams(location.search);
  const rect = area ?? { x:Number(query.get('x')),y:Number(query.get('y')),width:Number(query.get('width')),height:Number(query.get('height')) };
  const [color,setColor]=useState('#ffffff');
  useEffect(()=>{let alive=true;void invoke<Appearance>('screen_appearance').then(settings=>{if(alive)setColor(settings.frameColor??'#ffffff');}).catch(()=>{});return()=>{alive=false;};},[]);
  return <div className="screen-indicator" aria-label="Área de captura"><CaptureFrame className="screen-recording-frame" image={kind==='image'} testId="recording-frame" width={rect.width} height={rect.height} color={color} style={{left:rect.x,top:rect.y}}/></div>;
}

