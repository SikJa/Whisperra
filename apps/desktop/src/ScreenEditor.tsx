import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { PaletteContents } from './PalettePanel';
import { selectionHex } from './palette';
import type { UnlistenFn } from '@tauri-apps/api/event';
import { listenCapture as listen } from './capture-events';
import { Circle, Triangle, Diamond, Hexagon, Star, MoreHorizontal, Trash2, X, Minus, Maximize2 } from 'lucide-react';
import { CaptureIcon, WHISPERA_ICONS, type CaptureIconName } from './capture-icons';
import ArchDock from './ArchDock';
import { blurredTile, bounds, commit, constrained, emptyHistory, fontSpec, hitTest, isShape, paint, redo, TEXT_FONTS, undo, type FontId, type Shape, type History, type Mark, type Point, type Tool } from './screen-annotations';
import './screen-recorder.css';
import './capture-line.css';
import { showWhenReady } from './screen-ready';
import CaptureFrame from './CaptureFrame';
import {useCaptureDock} from './CaptureDock';
import type {CaptureContext} from './EditableCaptureFrame';
import { commandKey, isMac } from './platform';
import {InkLayer} from './screen-ink-cache';
import {frozenImageType} from './frozen-image';

type Context = CaptureContext;
type Action = { action: string; value?: string };
type Feedback = { tool: Tool; color: string; width: number; font: FontId; canUndo: boolean; canRedo: boolean; count: number; busy: boolean; error: string };
const defaults: Feedback = { tool: 'pointer', color: '#ff4545', width: 3, font: 'sans', canUndo: false, canRedo: false, count: 0, busy: false, error: '' };
const tools: readonly [Tool, CaptureIconName, string, string][] = [
  ['pointer', 'pointer', 'Puntero / seleccionar', 'V'],
  ['pen', 'pen', 'Lápiz', 'P'],
  ['line', 'line', 'Línea', 'L'],
  ['arrow', 'arrow', 'Flecha', 'A'],
  ['rectangle', 'rectangle', 'Recuadro', 'R'],
  ['highlight', 'highlight', 'Resaltador', 'H'],
  ['text', 'text', 'Texto', 'T'],
  ['blur', 'blur', 'Bloque difuminado', 'B'],
];
const shapes = [['rectangle',Circle,'Rectángulo'],['ellipse',Circle,'Círculo / elipse'],['triangle',Triangle,'Triángulo'],['diamond',Diamond,'Rombo'],['hexagon',Hexagon,'Hexágono'],['star',Star,'Estrella']] as const;
function preferences() {
  try { const p = JSON.parse(localStorage.getItem('whispera.ink.v1') ?? '{}');
    const font: FontId = TEXT_FONTS.some(f => f.id === p.font) ? p.font : 'sans';
    return { color: /^#[0-9a-f]{6}$/i.test(p.color) ? p.color : defaults.color, width: [2,3,5,8].includes(p.width) ? p.width : 3, font };
  } catch { return { color: defaults.color, width: 3, font: 'sans' as FontId }; }
}
function shortcut(e: KeyboardEvent): Action | undefined {
  if ((e.target as HTMLElement).closest('input,textarea,select,[contenteditable="true"]')) return;
  if (e.metaKey && !isMac) return;
  const key = e.key.toLowerCase();
  if (e.ctrlKey || e.metaKey) {
    if (key === 'z') return { action: e.shiftKey ? 'redo' : 'undo' };
    if (key === 'y') return { action: 'redo' };
    if (key === 'c') return { action: 'copy' };
    if (key === 's') return { action: 'save' };
    return;
  }
  if (key === 'escape') return { action: 'escape' };
  if (key === 'delete') return { action: e.shiftKey ? 'clear' : 'delete' };
  // Number row picks tools in dock order (1 = puntero … 8 = difuminado), all within
  // reach of the left hand; letters keep working as before.
  const digit = /^(Digit|Numpad)([1-8])$/.exec(e.code);
  if (digit && !e.altKey && !e.shiftKey) return { action: 'tool', value: tools[Number(digit[2]) - 1][0] };
  const tool = tools.find(t => t[3].toLowerCase() === key);
  if (tool && !e.altKey) return { action: 'tool', value: tool[0] };
}
function useContext(enabled = true) {
  const [context, setContext] = useState<Context>();
  useEffect(() => {
    if (!enabled) return;
    let alive = true, revision = 0; let remove: UnlistenFn | undefined;
    void (async () => {
      const unlisten = await listen<Context|null>('screen-editor-reset', e => { revision++; if (alive) setContext(e.payload??undefined); });
      if (!alive) { unlisten(); return; } remove = unlisten;
      const requested = revision;
      const current = await invoke<Context | null>('screen_editor_context');
      if (alive && revision === requested) setContext(current??undefined);
    })().catch(() => {});
    return () => { alive = false; remove?.(); };
  }, [enabled]);
  return context;
}
/** While the frame is shrunk, this window still shows the previous area until release:
 * dim what now falls outside the frame, like the frozen desktop around it. */
function InkCropDim({id,offset}:{id:string;offset?:{x:number;y:number}}) {
  const [crop,setCrop]=useState<{x:number;y:number;width:number;height:number}|null>(null);
  useEffect(()=>{
    let alive=true;let remove:UnlistenFn|undefined;
    void listen<typeof crop>('screen-ink-crop',e=>{if(alive)setCrop(e.payload);}).then(off=>{if(alive)remove=off;else off();});
    return()=>{alive=false;remove?.();};
  },[id]);
  return crop?<div className="screen-ink-dim" style={{left:(offset?.x??0)+crop.x,top:(offset?.y??0)+crop.y,width:crop.width,height:crop.height,borderRadius:Math.min(14,crop.width/2,crop.height/2)}}/>:null;
}
export function ScreenInk({ context: propContext, embedded = false }: { context?: Context; embedded?: boolean } = {}) {
  const loaded = useContext(!propContext);
  const context = propContext ?? loaded;
  return context ? <><Ink key={context.id} context={context} embedded={embedded} />{context.kind==='image'&&<InkCropDim key={context.id+'-crop'} id={context.id} offset={embedded?context.rect:undefined}/>}</> : null;
}
function Ink({ context, embedded = false }: { context: Context; embedded?: boolean }) {
  const canvas = useRef<HTMLCanvasElement>(null), background = useRef<HTMLImageElement | null>(null);
  const fullBackground=useRef(false);
  const [inkLayer]=useState(()=>new InkLayer());
  const history = useRef<History>(emptyHistory());
  const previousRect=useRef(context.rect);
  const draft = useRef<Mark | null>(null), moving = useRef<{ start: Point; mark: Mark; dx: number; dy: number } | null>(null);
  const frame = useRef(0), selected = useRef<string | undefined>(undefined);
  const [version, setVersion] = useState(0), [options, setOptions] = useState(preferences);
  const [tool, setTool] = useState<Tool>('pointer'), [error, setError] = useState(''), [busy, setBusy] = useState(false);
  const [text, setText] = useState<{ point: Point; value: string }>();
  const textInputRef = useRef<HTMLInputElement>(null);
  const actions = useRef<(a: Action) => void>(() => {}), live = useRef(true), working = useRef(false);
  useEffect(() => {
    if (!text) return;
    const focusInput = () => {
      if ('__TAURI_INTERNALS__' in window) {
        void import('@tauri-apps/api/window').then(({ getCurrentWindow }) => getCurrentWindow().setFocus()).catch(() => {});
      }
      textInputRef.current?.focus();
    };
    const id = requestAnimationFrame(focusInput);
    return () => cancelAnimationFrame(id);
  }, [text?.point.x, text?.point.y]);
  const shown = useRef(false), exporting = useRef(false);
  const earlyExport = useRef<'copy' | 'save' | undefined>(undefined);
  // A copy/save asked for while the frozen image still loads runs once it is ready, instead of
  // being dropped (the first Ctrl+C after a capture often arrived before the image did).
  const pendingExport = useRef<'copy' | 'save' | undefined>(undefined);
  const paintBackground=(ctx:CanvasRenderingContext2D)=>{
    if(!background.current)return;
    if(fullBackground.current&&context.rect) {
      ctx.drawImage(background.current,context.rect.x*context.scale,context.rect.y*context.scale,context.width*context.scale,context.height*context.scale,0,0,context.width,context.height);
    } else ctx.drawImage(background.current,0,0,context.width,context.height);
  };
  const draw = () => {
    const ctx = canvas.current?.getContext('2d'); if (!ctx) return;
    ctx.setTransform(context.scale,0,0,context.scale,0,0); ctx.clearRect(0,0,context.width,context.height);
    const layer=inkLayer.render(history.current.present,moving.current?.mark.id,
      context.width,context.height,context.scale,
      `${context.width}:${context.height}:${context.scale}:${context.rect?.x}:${context.rect?.y}`,
      background.current,paintBackground);
    if(layer){
      ctx.setTransform(1,0,0,1,0,0);ctx.drawImage(layer,0,0);
      ctx.setTransform(context.scale,0,0,context.scale,0,0);
    } else {
      paintBackground(ctx);
      for (const mark of history.current.present) if (mark.id !== moving.current?.mark.id) paint(ctx,mark);
    }
    if (draft.current) paint(ctx,draft.current);
    if (selected.current && context.kind === 'image' && tool === 'pointer') {
      const mark = history.current.present.find(m => m.id === selected.current); if (!mark) return;
      const b = bounds(mark); ctx.save(); ctx.strokeStyle = '#9775fa'; ctx.lineWidth = 1; ctx.setLineDash([4,3]); ctx.strokeRect(b.x-4,b.y-4,b.width+8,b.height+8); ctx.restore();
    }
  };
  const schedule = () => { if (!frame.current) frame.current = requestAnimationFrame(() => { frame.current = 0; draw(); }); };
  const changed = () => { setVersion(v => v+1); schedule(); };
  const commitText = () => {
    if (text?.value.trim()) {
      const mark: Mark = { id: crypto.randomUUID(), tool: 'text', ...options, points: [text.point], text: text.value.slice(0,300) };
      history.current = commit(history.current,[...history.current.present,mark]); changed();
    }
    setText(undefined);
  };
  const finishBlur=async(mark:Mark)=>{
    const b=bounds(mark);if(b.width<2||b.height<2){draft.current=null;schedule();return;}
    working.current=true;setBusy(true);
    try{
      // A still image blurs its frozen pixels, never the live desktop: wait for them to load.
      for(let waited=0;context.kind==='image'&&!background.current&&live.current&&waited<5000;waited+=16)await new Promise(r=>setTimeout(r,16));
      if(context.kind==='image'&&!background.current)throw new Error('La imagen todavía se está cargando. Volvé a intentar.');
      if(context.kind==='image'&&background.current)mark.bitmap=blurredTile(background.current,b.width,b.height,context.scale,fullBackground.current&&context.rect?{...b,x:b.x+context.rect.x,y:b.y+context.rect.y}:b);
      else{
        const bytes=await invoke<number[]>('screen_editor_sample',{id:context.id,rect:b});
        const url=URL.createObjectURL(new Blob([new Uint8Array(bytes)],{type:'image/png'}));
        try{const image=new Image();image.src=url;await image.decode();mark.bitmap=blurredTile(image,b.width,b.height,context.scale);}finally{URL.revokeObjectURL(url);}
      }
      if(live.current)history.current=commit(history.current,[...history.current.present,mark]);
    }catch(e){if(live.current)setError(String(e));}
    finally{draft.current=null;working.current=false;if(live.current){setBusy(false);changed();}}
  };
  const exportImage = async (action: 'copy' | 'save') => {
    if (context.kind !== 'image' || exporting.current) return;
    // While the background still loads, Ctrl+C and Copiar pressed together are one request.
    if (!background.current && earlyExport.current === action) return;
    // Without marks Rust exports its own crop, so the background is not needed.
    if (working.current || (!background.current && history.current.present.length)) { pendingExport.current = action; return; }
    exporting.current = true; working.current = true; setBusy(true); setError(''); selected.current = undefined; draw();
    try {
      // The native editor already owns the exact frozen crop. Without marks,
      // avoid another canvas PNG encode and a potentially huge JSON byte array.
      if (!history.current.present.length) {
        if (!background.current) earlyExport.current = action;
        await invoke('screen_image_export', { id: context.id, action, bytes: [] });
        return;
      }
      const result = document.createElement('canvas'); result.width = Math.round(context.width*context.scale); result.height = Math.round(context.height*context.scale);
      const ctx = result.getContext('2d')!; ctx.setTransform(context.scale,0,0,context.scale,0,0);
      paintBackground(ctx);
      for (const mark of history.current.present) paint(ctx,mark);
      const blob = await new Promise<Blob>((resolve,reject) => result.toBlob(b => b ? resolve(b) : reject(new Error('No se pudo preparar la imagen')), 'image/png'));
      // Keep PNG bytes binary: large captures must not become numeric JSON arrays.
      await invoke('screen_image_export_binary', await blob.arrayBuffer(), {headers:{
        'x-whispera-session':context.id, 'x-whispera-action':action,
      }});
    } catch (e) { earlyExport.current = undefined; if (live.current) setError(String(e)); }
    finally { exporting.current = false; working.current = false; if (live.current) setBusy(false); }
  };
  actions.current = a => {
    if (working.current && !['tool','color','width','font','close','escape','copy','save'].includes(a.action)) return;
    setError('');
    if (a.action === 'tool') { selected.current = undefined; setTool(a.value as Tool); }
    else if (a.action === 'color' && /^#[0-9a-f]{6}$/i.test(a.value ?? '')) setOptions(o => ({ ...o, color: a.value! }));
    else if (a.action === 'width') setOptions(o => ({ ...o, width: Math.min(8,Math.max(2,Number(a.value)||3)) }));
    else if (a.action === 'font' && TEXT_FONTS.some(f => f.id === a.value)) setOptions(o => ({ ...o, font: a.value as FontId }));
    else if (a.action === 'undo') { if (draft.current) draft.current = null; else history.current = undo(history.current); selected.current = undefined; changed(); }
    else if (a.action === 'redo') { history.current = redo(history.current); selected.current = undefined; changed(); }
    else if (a.action === 'clear' && history.current.present.length) { history.current = commit(history.current,[]); selected.current = undefined; changed(); }
    else if (a.action === 'delete' && selected.current) { history.current = commit(history.current,history.current.present.filter(m => m.id !== selected.current)); selected.current = undefined; changed(); }
    else if (a.action === 'copy' || a.action === 'save') void exportImage(a.action);
    else if (a.action === 'print' && context.kind === 'image') { selected.current = undefined; draw(); void invoke('screen_editor_print',{ id:context.id }).catch(e => setError(String(e))); }
    else if (a.action === 'reselect' && context.kind === 'image') void invoke('screen_select_image').catch(e => setError(String(e)));
    else if (a.action === 'close' || a.action === 'escape') {
      pendingExport.current = undefined;
      if (context.kind === 'image') void invoke('screen_cancel_selection').catch(e => setError(String(e)));
      else void invoke('screen_escape').catch(e => setError(String(e)));
    }
  };
  useEffect(() => {
    if (busy || !pendingExport.current || !background.current) return;
    const action = pendingExport.current; pendingExport.current = undefined;
    void exportImage(action);
  }, [busy]);
  useEffect(() => {
    live.current = true; let unlisten: UnlistenFn | undefined;
    void (async () => {
      const remove = await listen<{ id:string; action:Action }>('screen-editor-action', e => { if (e.payload.id === context.id) actions.current(e.payload.action); });
      if (!live.current) { remove(); return; } unlisten = remove;
      if(context.kind==='video'){draw();await showWhenReady('screen_editor_ready',{id:context.id},()=>live.current);}
    })().catch(e => { if (live.current) setError(String(e)); });
    const key = (e:KeyboardEvent) => {
      const action = shortcut(e); if (!action) return;
      if (context.kind === 'video' && ['copy','save'].includes(action.action)) return;
      e.preventDefault();
      if (action.action === 'tool') void invoke('screen_editor_action',{ id:context.id,action }).catch(e => setError(String(e)));
      else actions.current(action);
    };
    window.addEventListener('keydown',key);
    return () => { live.current = false; unlisten?.(); cancelAnimationFrame(frame.current); inkLayer.clear(); window.removeEventListener('keydown',key); };
  }, [context.id]);
  useLayoutEffect(()=>{
    let alive=true,url='';
    cancelAnimationFrame(frame.current);frame.current=0;
    const previous=previousRect.current,next=context.rect;
    if(previous&&next&&(previous.x!==next.x||previous.y!==next.y)){
      const shift=(marks:Mark[])=>marks.map(mark=>({...mark,points:mark.points.map(p=>({x:p.x+previous.x-next.x,y:p.y+previous.y-next.y}))}));
      history.current={past:history.current.past.map(shift),present:shift(history.current.present),future:history.current.future.map(shift)};
    }
    previousRect.current=next;draft.current=null;moving.current=null;setText(undefined);
    // Changing canvas dimensions clears its bitmap. Repaint before the browser
    // presents that frame, keeping the previous image until the new crop decodes.
    draw();
    if(context.kind==='image'&&fullBackground.current&&background.current) {
      setError('');
      if(shown.current){working.current=false;setBusy(false);}
      else {
        working.current=true;setBusy(true);
        void showWhenReady('screen_editor_ready',{id:context.id},()=>alive)
          .then(()=>{if(alive)shown.current=true;})
          .catch(e=>{if(alive)setError(String(e));})
          .finally(()=>{if(alive){working.current=false;setBusy(false);}});
      }
      return()=>{alive=false;};
    }
    if(context.kind==='image'){
      setError('');
      const full=!!context.rect;
      // The frozen desktop under this window already shows the exact crop, so the editor is
      // shown and usable at once. The background (a whole-monitor image) loads behind it:
      // it is only needed for blur and for copying an image that has marks.
      // Re-cropping an already visible editor must not steal focus from its controls.
      if(!shown.current)void showWhenReady('screen_editor_ready',{id:context.id},()=>alive)
        .then(()=>{if(alive)shown.current=true;})
        .catch(e=>{if(alive)setError(String(e));});
      void(async()=>{
        const bytes=await invoke<ArrayBuffer|number[]>(full?'screen_editor_background':'screen_editor_image',{id:context.id});
        if(!alive)return;
        const data=bytes instanceof ArrayBuffer?bytes:new Uint8Array(bytes);
        url=URL.createObjectURL(new Blob([data],{type:full?frozenImageType(data):'image/png'}));
        const image=new Image();image.src=url;await image.decode();
        if(!alive)return;background.current=image;fullBackground.current=full;draw();
        const pending=pendingExport.current;
        if(pending&&!working.current){pendingExport.current=undefined;void exportImage(pending);}
      })().catch(e=>{if(alive)setError(String(e));});
      return()=>{alive=false;if(url)URL.revokeObjectURL(url);};
    }
    return()=>{alive=false;};
  },[context.id,context.rect?.x,context.rect?.y,context.width,context.height]);
  useEffect(() => {
    draw();
    try { localStorage.setItem('whispera.ink.v1',JSON.stringify(options)); } catch { /* Storage is optional. */ }
    void invoke('screen_editor_feedback',{ id:context.id,feedback:{ tool,...options,canUndo:!!history.current.past.length,canRedo:!!history.current.future.length,count:history.current.present.length,busy,error } }).catch(() => {});
  }, [version,tool,options,busy,error,context.id]);
  const point = (e: React.PointerEvent) => {
    const r = e.currentTarget.getBoundingClientRect();
    return { x:Math.max(0,Math.min(context.width,e.clientX - r.left)),y:Math.max(0,Math.min(context.height,e.clientY - r.top)) };
  };
  const inkStyle: CSSProperties | undefined = embedded && context.rect
    ? {
        left: context.rect.x,
        top: context.rect.y,
        width: context.width,
        height: context.height,
        right: 'auto',
        bottom: 'auto',
        pointerEvents: context.kind === 'video' && tool === 'pointer' ? 'none' : 'auto',
      }
    : undefined;
  return <div className="screen-ink" style={inkStyle} data-tool={tool} data-session={context.id} data-kind={context.kind} data-embedded={embedded || undefined}>
    {context.kind==='video'&&<EscNotice/>}
    {context.kind==='image'&&!context.rect&&<CaptureFrame className="screen-image-frame" width={context.width} height={context.height} color={context.frame_color}/>}
    <canvas ref={canvas} style={context.kind === 'image' ? {borderRadius:Math.min(14,context.width/2,context.height/2)} : undefined} aria-label={context.kind === 'image' ? 'Editar captura' : 'Dibujar sobre video'} width={Math.round(context.width*context.scale)} height={Math.round(context.height*context.scale)}
      onPointerDown={e => {
        if (e.button !== 0 || busy) return;
        const p = point(e);
        if (tool === 'text') {
          e.preventDefault();
          if (text) { commitText(); return; }
          setText({ point: p, value: '' });
          return;
        }
        e.preventDefault(); commitText(); e.currentTarget.setPointerCapture(e.pointerId);
        if (tool === 'pointer') {
          const mark = hitTest(history.current.present,p); selected.current = mark?.id;
          moving.current = mark ? { start:p,mark,dx:0,dy:0 } : null; draft.current = mark ?? null; schedule(); return;
        }
        selected.current = undefined;
        if (history.current.present.length >= 500) { setError('Borrá algunas marcas para seguir dibujando.'); return; }
        draft.current = { id:crypto.randomUUID(),tool,...options,points:[p] }; schedule();
      }} onPointerMove={e => {
        const mark = draft.current; if (!mark) return; const p = point(e);
        if (moving.current) { const dx = p.x - moving.current.start.x, dy = p.y - moving.current.start.y; moving.current.dx = dx; moving.current.dy = dy; draft.current = {...mark,points:moving.current.mark.points.map(v => ({x:v.x+dx,y:v.y+dy}))}; }
        else if (mark.tool === 'pen' || mark.tool === 'highlight') { if (mark.points.length < 5000) mark.points.push(p); }
        else mark.points = [mark.points[0],constrained(mark.points[0],p,mark.tool,e.shiftKey)];
        schedule();
      }} onPointerUp={() => {
        if (!draft.current) return; const mark = draft.current;
        if (mark.tool==='blur'&&!moving.current) {void finishBlur(mark);return;}
        if (moving.current) {
          if (moving.current.dx !== 0 || moving.current.dy !== 0) history.current = commit(history.current,history.current.present.map(m => m.id === mark.id ? mark : m));
        } else history.current = commit(history.current,[...history.current.present,mark]);
        draft.current = null; moving.current = null; changed();
      }} onPointerCancel={() => { draft.current = null; moving.current = null; schedule(); }} />
    {text && (() => {
      const spec = fontSpec(options.font);
      const left = Math.min(text.point.x, Math.max(0, context.width - 220));
      const top = Math.min(text.point.y, Math.max(0, context.height - 44));
      return (
        <div className="screen-text-wrap" style={{ left, top }} onPointerDown={e => e.stopPropagation()}>
          <div className="screen-text-fonts" role="group" aria-label="Tipografía">
            {TEXT_FONTS.map(f => (
              <button
                key={f.id}
                type="button"
                aria-pressed={options.font === f.id}
                style={{ fontFamily: f.family }}
                onMouseDown={e => e.preventDefault()}
                onClick={() => { setOptions(o => ({ ...o, font: f.id })); textInputRef.current?.focus(); }}
              >
                {f.label}
              </button>
            ))}
          </div>
          <input
            ref={textInputRef}
            autoFocus
            className="screen-text-entry"
            aria-label="Texto de la marca"
            placeholder="Escribí acá…"
            maxLength={300}
            style={{ color: options.color, fontSize: 14 + options.width * 3, fontFamily: spec.family, fontWeight: spec.weight }}
            value={text.value}
            onChange={e => setText({ ...text, value: e.target.value })}
            onBlur={commitText}
            onKeyDown={e => {
              if (e.key === 'Enter') { e.preventDefault(); commitText(); }
              if (e.key === 'Escape') { e.stopPropagation(); setText(undefined); }
            }}
          />
        </div>
      );
    })()}
  </div>;
}
// "Press Esc again" in the middle of the recorded area. It lives in the existing
// ink layer (excluded from the recording); a separate window could deadlock.
function EscNotice() {
  const [notice,setNotice]=useState('');
  useEffect(()=>{
    let alive=true;let timer:ReturnType<typeof setTimeout>|undefined;
    const poll=async()=>{try{const value=await invoke<VideoStatus>('screen_status');if(alive)setNotice(value.notice??'');}catch{/* the HUD reports errors */}finally{if(alive)timer=setTimeout(poll,250);}};
    void poll();return()=>{alive=false;clearTimeout(timer);};
  },[]);
  return notice?<div className="screen-esc-notice" role="status"><i/>Apretá <kbd>Esc</kbd> otra vez para terminar la grabación</div>:null;
}
export function ScreenTools() { const context = useContext(); return context ? <Toolbar key={context.id} context={context}/> : null; }
// Unified ArchDock now lives in ScreenTools for both video and image modes.
export function ScreenHud() { return null; }
type VideoStatus = {phase:string;seconds:number;error:string;notice?:string};
function useEditorControls(context:Context) {
  const [feedback,setFeedback] = useState<Feedback>({...defaults,...preferences()});
  const [error,setError] = useState('');
  const send = (action:Action) => {setError('');return invoke('screen_editor_action',{ id:context.id,action }).catch(e => setError(String(e)));};
  useEffect(() => {
    let alive = true, revision = 0; let remove:UnlistenFn|undefined;
    void (async () => {
      const off = await listen<{id:string;feedback:Partial<Feedback>}>('screen-editor-feedback',e => { if(alive && e.payload.id===context.id) {revision++;setFeedback(f => ({...f,...e.payload.feedback}));} });
      if(!alive){off();return;} remove=off;
      const requested=revision;
      const current = await invoke<Partial<Feedback>>('screen_editor_feedback_get'); if(alive&&revision===requested) setFeedback(f=>({...f,...current}));
      await showWhenReady('screen_editor_ready',{id:context.id},()=>alive);
    })().catch(e=>{if(alive)setError(String(e));});
    const key=(e:KeyboardEvent)=>{const a=shortcut(e);if(!a)return;if(context.kind==='video'&&['copy','save'].includes(a.action))return;e.preventDefault();if(a.action==='escape')void invoke('screen_escape').catch(e=>setError(String(e)));else void send(a);};
    window.addEventListener('keydown',key);
    return()=>{alive=false;remove?.();window.removeEventListener('keydown',key);};
  },[context.id]);
  return {feedback,send,setError,notice:(error||feedback.error)&&<div className="capture-error" role="alert">{error||feedback.error}<button aria-label="Cerrar aviso" onClick={()=>{setError('');setFeedback(f=>({...f,error:''}));}}>×</button></div>};
}
function Toolbar({ context }: { context:Context }) {
  const {feedback,send,setError,notice}=useEditorControls(context);
  const [videoStatus,setVideoStatus]=useState<VideoStatus>({phase:'starting',seconds:0,error:''});
  const [videoBusy,setVideoBusy]=useState(false);
  const [copied,setCopied]=useState(false);
  const dockElement=useRef<HTMLDivElement>(null);
  const dock=useCaptureDock(context.id,dockElement,setError,async()=>{clearTimeout(timer.current);++epoch.current;setPanel(undefined);setClosing(false);setLayout({railX:4,railY:4,menuX:58,menuY:4});await invoke('screen_tools_panel',{id:context.id,open:false,compact:dock.compact,anchor:0,panelHeight:100});});
  const compact=dock.compact;
  const edge=dock.edge??'bottom';
  const vertical=edge==='left'||edge==='right';
  const [shape,setShape]=useState<Shape>('rectangle');
  const [panel,setPanel]=useState<'shapes'|'fonts'|'color'|'width'|'more'>();
  const [closing,setClosing]=useState(false);
  const [layout,setLayout]=useState<{railX:number;railY:number;menuX:number;menuY:number;side?:string}>({railX:4,railY:4,menuX:58,menuY:4,side:'above'});
  const timer=useRef<ReturnType<typeof setTimeout>>(undefined), epoch=useRef(0);
  const panelElement=useRef<HTMLDivElement>(null), panelMetrics=useRef({anchor:0,width:228,inset:0});
  useEffect(()=>{
    if(context.kind!=='video')return;
    let alive=true;let pollTimer:ReturnType<typeof setTimeout>;
    const poll=async()=>{try{const value=await invoke<VideoStatus>('screen_status');if(alive)setVideoStatus(old=>old.phase===value.phase&&Math.floor(old.seconds)===Math.floor(value.seconds)&&old.error===value.error&&old.notice===value.notice?old:value);}catch(e){if(alive)setError(String(e));}finally{if(alive)pollTimer=setTimeout(poll,400);}};
    void poll();
    return()=>{alive=false;clearTimeout(pollTimer);};
  },[context.id,context.kind]);
  const runVideo=async(command:string)=>{setVideoBusy(true);setError('');try{await invoke(command,command==='screen_video_snapshot'?{id:context.id}:undefined);}catch(e){setError(String(e));}finally{setVideoBusy(false);}};
  const copyNow=async()=>{setCopied(true);await new Promise(r=>setTimeout(r,200));await send({action:'copy'});};
  useEffect(()=>{
    let alive=true,remove:UnlistenFn|undefined;
    void listen<string>('screen-editor-drag',e=>{
      if(!alive||e.payload!==context.id)return;
      clearTimeout(timer.current);++epoch.current;
      setPanel(undefined);setClosing(false);setLayout({railX:4,railY:4,menuX:58,menuY:4});
    }).then(off=>{if(alive)remove=off;else off();});
    return()=>{alive=false;remove?.();};
  },[context.id]);
  const closePanel=()=>{
    const request=++epoch.current;setClosing(true);clearTimeout(timer.current);
    const duration=matchMedia('(prefers-reduced-motion: reduce)').matches?0:parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--dropdown-close-dur'))||150;
    timer.current=setTimeout(()=>{setPanel(undefined);setClosing(false);void invoke<typeof layout>('screen_tools_panel',{id:context.id,open:false,compact,anchor:0,panelHeight:100}).then(next=>{if(request===epoch.current)setLayout(next);}).catch(e=>setError(String(e)));},duration);
  };
  const computeInset=(anchorPos:number,pWidth:number,pHeight:number):number=>{
    const host=dockElement.current;if(!host)return 0;
    const topEl=host.querySelector<HTMLElement>('.arch-dock-top');
    const botEl=host.querySelector<HTMLElement>('.arch-dock-bottom');
    if(!topEl||!botEl)return 0;
    const dRect=host.getBoundingClientRect(), tRect=topEl.getBoundingClientRect(), bRect=botEl.getBoundingClientRect();
    if(!vertical){
      const a0=tRect.left-dRect.left-4, a1=tRect.right-dRect.left+4;
      const m0=anchorPos-pWidth/2, m1=anchorPos+pWidth/2;
      if(m1>a0&&m0<a1)return 0;
      return edge==='bottom'?Math.max(0,bRect.top-dRect.top):Math.max(0,dRect.bottom-bRect.bottom);
    }
    const a0=tRect.top-dRect.top-4, a1=tRect.bottom-dRect.top+4;
    const m0=anchorPos-pHeight/2, m1=anchorPos+pHeight/2;
    if(m1>a0&&m0<a1)return 0;
    return edge==='left'?Math.max(0,dRect.right-bRect.right):Math.max(0,bRect.left-dRect.left);
  };
  const openPanel=async(name:NonNullable<typeof panel>,button:HTMLButtonElement)=>{
    if(panel===name&&!closing){closePanel();return;}
    const request=++epoch.current;clearTimeout(timer.current);setClosing(false);
    const host=dockElement.current;
    const dRect=host?.getBoundingClientRect();
    const r=button.getBoundingClientRect();
    const anchor=vertical
      ?(dRect?r.top-dRect.top+r.height/2:r.top-layout.railY+r.height/2)
      :(dRect?r.left-dRect.left+r.width/2:r.left-layout.railX+r.width/2);
    const pWidth=name==='color'?228:name==='shapes'?216:name==='more'?204:176;
    const pHeight=name==='color'?232:name==='shapes'?172:name==='more'?144:166;
    const inset=computeInset(anchor,pWidth,pHeight);
    panelMetrics.current={anchor,width:pWidth,inset};
    try{const next=await invoke<typeof layout>('screen_tools_panel',{id:context.id,open:true,compact,anchor,panelHeight:pHeight,panelWidth:pWidth,inset});if(request===epoch.current){setLayout(next);setPanel(name);}}catch(e){setError(String(e));}
  };
  useEffect(()=>{if(!panel)return;const blur=()=>closePanel();const outside=(e:PointerEvent)=>{if(!(e.target as HTMLElement).closest('.arch-dock,.capture-line-panel'))closePanel();};const key=(e:KeyboardEvent)=>{if(e.key==='Escape'){e.preventDefault();e.stopImmediatePropagation();closePanel();}};window.addEventListener('blur',blur);window.addEventListener('pointerdown',outside);window.addEventListener('keydown',key,true);return()=>{window.removeEventListener('blur',blur);window.removeEventListener('pointerdown',outside);window.removeEventListener('keydown',key,true);};},[panel,compact]);
  useEffect(()=>()=>{clearTimeout(timer.current);++epoch.current;},[]);
  useEffect(()=>{
    const element=panelElement.current;if(!element||closing)return;
    const request=epoch.current;let height=0;
    const observer=new ResizeObserver(()=>{
      const next=Math.ceil(element.offsetHeight);
      if(next<40||next===height)return;height=next;
      const {anchor,width}=panelMetrics.current;
      const inset=computeInset(anchor,width,next);
      panelMetrics.current.inset=inset;
      void invoke<typeof layout>('screen_tools_panel',{id:context.id,open:true,compact,anchor,panelHeight:next,panelWidth:width,inset}).then(value=>{if(epoch.current===request)setLayout(value);}).catch(e=>setError(String(e)));
    });
    observer.observe(element);return()=>observer.disconnect();
  },[panel,closing,compact,context.id,edge]);
  const choose=async(value:Tool)=>{closePanel();await send({action:'tool',value});};
  const toggleCompact=async()=>{
    try {
      clearTimeout(timer.current);++epoch.current;setPanel(undefined);setClosing(false);
      await invoke('screen_tools_panel',{id:context.id,open:false,compact:!compact,anchor:0,panelHeight:100}).catch(()=>{});
      if(!compact&&context.kind==='video')await send({action:'tool',value:'pointer'});
      await dock.change({compact:!compact});
      setLayout({railX:4,railY:4,menuX:58,menuY:4});
    }catch(e){setError(String(e));}
  };
  const paused=videoStatus.phase==='paused';
  const vLabel=videoStatus.phase==='starting'?'Iniciando…':paused?'En pausa':videoStatus.phase==='pausing'?'Pausando…':videoStatus.phase==='resuming'?'Reanudando…':videoStatus.phase==='saving'?'Preparando…':'Grabando';
  const vTime=videoStatus.phase==='starting'?'…':`${Math.floor(videoStatus.seconds/60).toString().padStart(2,'0')}:${Math.floor(videoStatus.seconds%60).toString().padStart(2,'0')}`;
  const activeVideo=['recording','paused'].includes(videoStatus.phase);
  const archTop = context.kind === 'video' ? (
    <>
      <span className="arch-video-time" data-paused={paused} data-vertical={vertical} title={vLabel}>
        <i /><output aria-label="Tiempo grabado">{vTime}</output>
      </span>
      <button disabled={videoBusy||!activeVideo} aria-label={paused?'Reanudar video':'Pausar video'} title={paused?'Reanudar':'Pausar'} onClick={()=>void runVideo('screen_pause')}>
        <span className="t-icon-swap" data-state={paused?'b':'a'}>
          <span className="t-icon" data-icon="a"><CaptureIcon set={WHISPERA_ICONS.pause} name="pause" size={15}/></span>
          <span className="t-icon" data-icon="b"><CaptureIcon set={WHISPERA_ICONS.play} name="play" size={15}/></span>
        </span>
      </button>
      <button className="arch-stop-btn" disabled={videoBusy||!activeVideo} aria-label="Detener video" title="Parar y guardar video" onClick={()=>void runVideo('screen_stop')}>
        <CaptureIcon set={WHISPERA_ICONS.stop} name="stop" size={15}/>
      </button>
      <button disabled={videoBusy||['saving','cancelling'].includes(videoStatus.phase)} aria-label="Regrabar video" title="Reiniciar / Regrabar" onClick={()=>void runVideo('screen_restart')}>
        <CaptureIcon set={WHISPERA_ICONS.restart} name="restart" size={15}/>
      </button>
      <button disabled={videoBusy||!activeVideo} aria-label="Capturar imagen del video" title="Capturar foto" onClick={()=>void runVideo('screen_video_snapshot')}>
        <CaptureIcon set={WHISPERA_ICONS.camera} name="camera" size={15}/>
      </button>
      <button disabled={videoBusy||['saving','cancelling'].includes(videoStatus.phase)} aria-label="Cancelar video" title="Cancelar y descartar" onClick={()=>void runVideo('screen_cancel')}>
        <CaptureIcon set={WHISPERA_ICONS.close} name="close" size={15}/>
      </button>
    </>
  ) : (
    <button className="arch-copy-btn" aria-label="Copiar" data-copied={copied} data-vertical={vertical} disabled={feedback.busy} title={`Copiar (${commandKey}+C)`} onClick={()=>void copyNow()}>
      <span className="t-icon-swap" data-state={copied?'b':'a'}>
        <span className="t-icon" data-icon="a"><CaptureIcon set={WHISPERA_ICONS.copy} name="copy" size={14}/></span>
        <span className="t-icon" data-icon="b"><CaptureIcon set={WHISPERA_ICONS.check} name="check" size={14}/></span>
      </span>
      {!vertical && <span>{copied ? 'Copiado' : 'Copiar'}</span>}
    </button>
  );
  const archBottom = (
    <>
      {dock.grip('herramientas')}
      {tools.map(([name, iconName, label, key]) => name === 'rectangle' ? (
        <button key={name} title="Formas · 5 o R (clic de nuevo para elegir otra forma)" aria-label="Formas" aria-expanded={panel==='shapes'&&!closing} aria-pressed={isShape(feedback.tool)} disabled={feedback.busy}
          onClick={e=>{ if(!isShape(feedback.tool)){ void send({action:'tool',value:shape}); } else { void openPanel('shapes',e.currentTarget); } }}
          onContextMenu={e=>{ e.preventDefault(); void openPanel('shapes',e.currentTarget); }}>
          <CaptureIcon set={WHISPERA_ICONS.rectangle} name="rectangle" size={16}/>
        </button>
      ) : name === 'text' ? (
        <button key={name} title="Texto · 7 o T (clic de nuevo para la tipografía)" aria-label={label} aria-expanded={panel==='fonts'&&!closing} aria-pressed={feedback.tool==='text'} disabled={feedback.busy}
          onClick={e=>{ if(feedback.tool!=='text'){ void send({action:'tool',value:'text'}); } else { void openPanel('fonts',e.currentTarget); } }}
          onContextMenu={e=>{ e.preventDefault(); void openPanel('fonts',e.currentTarget); }}>
          <CaptureIcon set={WHISPERA_ICONS.text} name="text" size={16}/>
        </button>
      ) : (
        <button key={name} title={`${label} · ${tools.findIndex(t=>t[0]===name)+1} o ${key}`} aria-label={label} aria-pressed={feedback.tool===name} disabled={feedback.busy} onClick={()=>void send({action:'tool',value:name})}>
          <CaptureIcon set={WHISPERA_ICONS[iconName]} name={iconName} size={16}/>
        </button>
      ))}
      <button title={`Deshacer · ${commandKey}+Z (funciona siempre que haya dibujos)`} aria-label="Deshacer" disabled={!feedback.canUndo||feedback.busy} onClick={()=>void send({action:'undo'})}>
        <CaptureIcon set={WHISPERA_ICONS.undo} name="undo" size={15}/>
      </button>
      <button aria-label="Elegir color" title="Color del trazo" aria-expanded={panel==='color'&&!closing} onClick={e=>void openPanel('color',e.currentTarget)}>
        <i className="capture-line-swatch" style={{background:feedback.color}}/>
      </button>
      <button title="Grosor del trazo" aria-label="Grosor" aria-expanded={panel==='width'&&!closing} onClick={e=>void openPanel('width',e.currentTarget)}>
        <i className="capture-line-width-dot" style={{width:4+feedback.width,height:4+feedback.width}}/>
      </button>
      <button title="Más herramientas" aria-label="Más herramientas" aria-expanded={panel==='more'&&!closing} onClick={e=>void openPanel('more',e.currentTarget)}>
        <MoreHorizontal size={15}/>
      </button>
      <button title="Minimizar barra de herramientas" aria-label="Minimizar barra de herramientas" onClick={()=>void toggleCompact()}>
        <Minus size={14}/>
      </button>
    </>
  );
  return <><div className="capture-dock-origin" data-settled={dock.settled} style={{left:layout.railX,top:layout.railY}}>
    {compact ? (
      <div ref={dockElement} className="arch-dock arch-dock-mini" data-session={context.id} data-vertical={vertical} style={{zoom:dock.zoom,'--dock-zoom':dock.zoom} as CSSProperties} aria-label="Herramientas minimizadas">
        {dock.grip('barra minimizada')}
        {context.kind === 'video' ? (
          <>
            <span className="arch-video-time" data-paused={paused} data-vertical={vertical} title={vLabel}>
              <i /><output aria-label="Tiempo grabado">{vTime}</output>
            </span>
            <button disabled={videoBusy||!activeVideo} aria-label={paused?'Reanudar video':'Pausar video'} title={paused?'Reanudar':'Pausar'} onClick={()=>void runVideo('screen_pause')}>
              <span className="t-icon-swap" data-state={paused?'b':'a'}>
                <span className="t-icon" data-icon="a"><CaptureIcon set={WHISPERA_ICONS.pause} name="pause" size={15}/></span>
                <span className="t-icon" data-icon="b"><CaptureIcon set={WHISPERA_ICONS.play} name="play" size={15}/></span>
              </span>
            </button>
            <button className="arch-stop-btn" disabled={videoBusy||!activeVideo} aria-label="Detener video" title="Parar y guardar video" onClick={()=>void runVideo('screen_stop')}>
              <CaptureIcon set={WHISPERA_ICONS.stop} name="stop" size={15}/>
            </button>
          </>
        ) : (
          <button className="arch-copy-btn" aria-label="Copiar" data-copied={copied} data-vertical={vertical} disabled={feedback.busy} title={`Copiar (${commandKey}+C)`} onClick={()=>void copyNow()}>
            <span className="t-icon-swap" data-state={copied?'b':'a'}>
              <span className="t-icon" data-icon="a"><CaptureIcon set={WHISPERA_ICONS.copy} name="copy" size={14}/></span>
              <span className="t-icon" data-icon="b"><CaptureIcon set={WHISPERA_ICONS.check} name="check" size={14}/></span>
            </span>
            {!vertical && <span>{copied ? 'Copiado' : 'Copiar'}</span>}
          </button>
        )}
        <button title="Mostrar herramientas" aria-label="Mostrar herramientas" onClick={()=>void toggleCompact()}>
          <Maximize2 size={13}/>
        </button>
      </div>
    ) : (
      <ArchDock dockRef={dockElement} session={context.id} edge={edge} zoom={dock.zoom} ariaLabel="Herramientas de captura" top={archTop} bottom={archBottom}/>
    )}
    {notice}
    {videoStatus.error&&<div className="capture-error" role="alert">{videoStatus.error}</div>}
  </div>{panel&&<div ref={panelElement} className={`capture-line-panel t-dropdown ${closing?'is-closing':'is-open'}`} style={{left:layout.menuX,top:layout.menuY,width:panelMetrics.current.width}} data-origin={layout.side==='above'?'bottom-center':layout.side==='below'?'top-center':layout.side==='right'?'center-left':'center-right'} role="dialog" aria-label={panel==='shapes'?'Formas':panel==='fonts'?'Tipografía':panel==='color'?'Color del trazo':panel==='width'?'Grosor':'Más herramientas'}>
    {panel==='color'?<div className="palette-dialog"><PaletteContents customOnly value={{base:'black',hex:feedback.color}} onChange={value=>void send({action:'color',value:selectionHex(value)})} close={closePanel}/></div>:<><div className="capture-panel-heading">{panel==='shapes'?'Formas':panel==='fonts'?'Tipografía':panel==='width'?'Grosor':'Más herramientas'}<button title="Cerrar panel" aria-label="Cerrar panel" onClick={closePanel}><X size={15}/></button></div>
    {panel==='shapes'?<div className="capture-shapes">{shapes.map(([name,Icon,label])=><button key={name} aria-label={label} aria-pressed={feedback.tool===name} onClick={()=>{setShape(name);void choose(name);}}>{name==='rectangle'?<CaptureIcon set={WHISPERA_ICONS.rectangle} name="rectangle" size={22}/>:<Icon size={22}/>}<span>{label==='Círculo / elipse'?'Elipse':label}</span></button>)}</div>:panel==='fonts'?<div className="capture-menu-actions">{TEXT_FONTS.map(f=><button key={f.id} aria-pressed={feedback.font===f.id} style={{fontFamily:f.family,fontWeight:f.weight}} onClick={()=>{void send({action:'font',value:f.id});closePanel();}}>{f.label}<span style={{marginLeft:'auto',opacity:.55,fontSize:11}}>Aa</span></button>)}</div>:panel==='width'?<div className="capture-stroke-options">{([[2,'Fino'],[3,'Normal'],[5,'Medio'],[8,'Grueso']] as const).map(([width,label])=><button key={width} aria-label={`Grosor ${label.toLowerCase()}`} aria-pressed={feedback.width===width} onClick={()=>void send({action:'width',value:String(width)})}><i style={{height:width}}/>{width} px</button>)}</div>:<div className="capture-menu-actions">{([['delete',X,'Eliminar selección',!feedback.count],['clear',Trash2,'Borrar todas las marcas',!feedback.count]] as const).map(([action,Icon,label,disabled])=><button key={action} disabled={disabled||feedback.busy} onClick={()=>void send({action})}><Icon size={16}/>{label}</button>)}<button onClick={()=>{closePanel();dock.resetPosition();}}><X size={14} style={{opacity:0}}/>Restablecer posición</button></div>}</>}
  </div>}</>;
}
