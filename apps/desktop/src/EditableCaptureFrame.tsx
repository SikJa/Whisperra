import {useEffect,useRef,useState,type CSSProperties,type PointerEvent} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {listenCapture as listen} from './capture-events';
import CaptureFrame from './CaptureFrame';
import {adjustSelection,type SelectionRect,type SelectionHandle} from './selection-geometry';
export type CaptureContext={id:string;kind:'image'|'video';width:number;height:number;scale:number;hud_scale?:number;hud_above?:boolean;frame_color?:string;rect?:SelectionRect;monitor_width?:number;monitor_height?:number;source_label?:string;embedded_ink?:boolean};
const handles:SelectionHandle[]=['n','ne','e','se','s','sw','w','nw'];
export default function EditableCaptureFrame({context}:{context:CaptureContext}) {
  const [rect,setRect]=useState(context.rect!),[busy,setBusy]=useState(false),[locked,setLocked]=useState(false),[hasMarks,setHasMarks]=useState(false),[dragging,setDragging]=useState(false),[error,setError]=useState('');
  const drag=useRef<{handle:SelectionHandle;rect:SelectionRect;x:number;y:number}|undefined>(undefined);
  const current=useRef(context.rect!),alive=useRef(true);
  const preview=useRef<{frame:number;pending?:SelectionRect;running?:Promise<void>;started?:Promise<unknown>}>({frame:0});
  const flushPreview=():Promise<void>=>{
    const state=preview.current;
    if(state.running)return state.running;
    const run=(async()=>{
      await state.started;
      while(alive.current&&state.pending){
        const next=state.pending;state.pending=undefined;
        await invoke('screen_frame_preview',{id:context.id,rect:next});
      }
    })();
    state.running=run;
    void run.finally(()=>{state.running=undefined;}).catch(()=>{});
    return run;
  };
  const queuePreview=(next:SelectionRect)=>{
    const state=preview.current;state.pending=next;
    if(state.frame)return;
    // One render and one native update per display frame, however fast the pointer reports.
    state.frame=requestAnimationFrame(()=>{state.frame=0;if(alive.current&&drag.current)setRect(current.current);void flushPreview().catch(e=>{if(alive.current)setError(String(e));});});
  };
  useEffect(()=>{current.current=context.rect!;setRect(context.rect!);},[context.rect?.x,context.rect?.y,context.width,context.height]);
  // When ScreenInk lives in a separate window (legacy preview), forward shortcuts.
  // When embedded in the same overlay window, ScreenInk already handles them directly.
  useEffect(()=>{
    if(context.embedded_ink)return;
    const key=(e:KeyboardEvent)=>{
      if(!(e.ctrlKey||e.metaKey))return;
      const k=e.key.toLowerCase();
      const action=k==='c'||k==='s'?(context.kind==='image'?(k==='c'?'copy':'save'):undefined):k==='z'?(e.shiftKey?'redo':'undo'):k==='y'?'redo':undefined;
      if(!action)return;
      e.preventDefault();
      void invoke('screen_editor_action',{id:context.id,action:{action}}).catch(e=>{if(alive.current)setError(String(e));});
    };
    window.addEventListener('keydown',key);
    return()=>window.removeEventListener('keydown',key);
  },[context.id,context.kind,context.embedded_ink]);
  // A drawing tool locks the handles; in video mode, handles also hide while drawing or
  // while marks are on screen so handle dots never leak into the recorded video corners.
  useEffect(()=>{
    let offLock:(()=>void)|undefined, offMarks:(()=>void)|undefined, live=true;
    setLocked(false); setHasMarks(false);
    void listen<boolean>('screen-frame-locked',e=>setLocked(e.payload)).then(f=>{if(live)offLock=f;else f();}).catch(()=>{});
    void listen<boolean>('screen-frame-marks',e=>setHasMarks(e.payload)).then(f=>{if(live)offMarks=f;else f();}).catch(()=>{});
    return()=>{live=false;offLock?.();offMarks?.();};
  },[context.id]);
  useEffect(()=>{alive.current=true;return()=>{alive.current=false;cancelAnimationFrame(preview.current.frame);preview.current.pending=undefined;};},[]);
  const start=(e:PointerEvent<HTMLButtonElement>,handle:SelectionHandle)=>{
    if(busy||locked||e.button!==0)return;e.preventDefault();e.stopPropagation();e.currentTarget.setPointerCapture(e.pointerId);
    drag.current={handle,rect:current.current,x:e.clientX,y:e.clientY};setError('');setDragging(true);
    preview.current.started=invoke('screen_frame_drag',{active:true});
    void preview.current.started.catch(e=>{if(alive.current)setError(String(e));});
  };
  const move=(e:PointerEvent<HTMLButtonElement>)=>{
    const d=drag.current;if(!d)return;
    current.current=adjustSelection(d.rect,d.handle,e.clientX-d.x,e.clientY-d.y,{width:context.monitor_width!,height:context.monitor_height!});
    queuePreview(current.current);
  };
  const finish=async(cancel=false)=>{
    const d=drag.current;if(!d)return;drag.current=undefined;
    setBusy(true);
    try {
      if(cancel)current.current=d.rect;
      setRect(current.current);
      cancelAnimationFrame(preview.current.frame);preview.current.frame=0;
      preview.current.pending=current.current;
      await flushPreview();
      if(!cancel&&JSON.stringify(current.current)!==JSON.stringify(d.rect)){
        await invoke('screen_resize_region',{id:context.id,rect:current.current});
        if(context.kind==='video'){
          for(let attempt=0;attempt<100&&alive.current;attempt++){
            const status=await invoke<{phase:string}>('screen_status');
            if(status.phase!=='reframing')break;
            await new Promise(resolve=>setTimeout(resolve,50));
          }
        }
      }
    }catch(e){if(alive.current){current.current=d.rect;setRect(d.rect);setError(String(e));}}
    finally{
      // Let the new border render before clipping the native window to its ring.
      if(alive.current&&context.kind==='image')await Promise.race([
        new Promise<void>(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>resolve()))),
        new Promise<void>(resolve=>setTimeout(resolve,80)),
      ]);
      await invoke('screen_frame_drag',{active:false}).catch(()=>{});if(alive.current){setBusy(false);setDragging(false);}
    }
  };
  const hideHandles = context.kind === 'video' && (locked || hasMarks);
  const monW = context.monitor_width ?? 0;
  const monH = context.monitor_height ?? 0;
  const touchLeft = monW > 0 && rect.x < 3;
  const touchTop = monH > 0 && rect.y < 3;
  const touchRight = monW > 0 && rect.x + rect.width > monW - 3;
  const touchBottom = monH > 0 && rect.y + rect.height > monH - 3;
  const touchAny = touchLeft || touchTop || touchRight || touchBottom;
  const canMove = monW === 0 || monH === 0 || rect.width < monW - 2 || rect.height < monH - 2;
  // When an edge touches the monitor boundary, outer box-shadow falls off-screen: draw
  // a crisp 2px inset blue border on touching edges while WDA_EXCLUDEFROMCAPTURE is active,
  // and drop all inset lines once `hideHandles` is set (WDA_NONE) so zero UI enters the video.
  const frameStyle: CSSProperties = { left: rect.x, top: rect.y };
  if (context.kind === 'video' && !hideHandles && touchAny) {
    const shadows = ['0 0 0 2px #0a84ff', '0 0 0 3px #0005'];
    if (touchTop) shadows.push('inset 0 2px 0 0 #0a84ff');
    if (touchBottom) shadows.push('inset 0 -2px 0 0 #0a84ff');
    if (touchLeft) shadows.push('inset 2px 0 0 0 #0a84ff');
    if (touchRight) shadows.push('inset -2px 0 0 0 #0a84ff');
    frameStyle.borderRadius = 0;
    (frameStyle as Record<string, string>)['--editable-frame-shadow'] = shadows.join(',');
  }
  const props=(handle:SelectionHandle)=>({disabled:busy||locked||hideHandles,onPointerDown:(e:PointerEvent<HTMLButtonElement>)=>start(e,handle),onPointerMove:move,onPointerUp:()=>void finish(),onPointerCancel:()=>void finish(true),onLostPointerCapture:()=>void finish(true)});
  return <div className="screen-indicator" aria-label="Área de captura editable"
    data-touch-top={touchTop || undefined}
    data-touch-right={touchRight || undefined}
    data-touch-bottom={touchBottom || undefined}
    data-touch-left={touchLeft || undefined}>
    <CaptureFrame width={rect.width} height={rect.height} color={context.frame_color} image={context.kind==='image'} dragging={dragging} testId="recording-frame" className={hideHandles?'editable-capture-frame editable-capture-frame-clean':'editable-capture-frame'} style={frameStyle}>
      {dragging && <div className="screen-selection-badge" style={{ top: rect.y >= 34 ? -32 : 8, left: 8 }}>{Math.round(rect.width)} × {Math.round(rect.height)}</div>}
      {!hideHandles && canMove && <button className="capture-frame-move" aria-label="Mover área de captura" title="Arrastrá para mover el área" {...props('move')}/>}
      {!hideHandles && handles.map(handle=><button key={handle} className={`capture-frame-handle capture-frame-handle-${handle}`} aria-label={`Cambiar tamaño ${handle}`} title="Arrastrá para cambiar el tamaño" {...props(handle)}/>)}
    </CaptureFrame>
    {error&&<div className="capture-frame-error" role="alert" style={{left:rect.x,top:Math.max(0,rect.y-32)}}>{error}</div>}
  </div>;
}
