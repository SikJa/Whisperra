import { DEFAULT_SETTINGS } from '../shared/types';
import { libraryWindow } from './window-lifecycle';
const invoke=(command:string,args:any={})=>(window as any).__TAURI_INTERNALS__.invoke(command,args);
const listeners=new Map<string,Set<Function>>();
const emit=(name:string,...args:any[])=>listeners.get(name)?.forEach(f=>f(...args));
const subscribe=(name:string,fn:Function)=>{if(!listeners.has(name))listeners.set(name,new Set());listeners.get(name)!.add(fn);return()=>listeners.get(name)!.delete(fn);};
const toast=(message:string)=>emit('Toast',{id:crypto.randomUUID(),message,tone:'info'});
let state:any={items:[],settings:{...DEFAULT_SETTINGS,launchAtLogin:false,stickPosition:'left',captureGlobal:true,hoverActivation:false,language:'es',tutorialCompleted:true,panelHeight:.9,autoDeleteHours:48,autoUpdates:false,updateMode:'off'},version:'Whispera'};
let busy=false;
let holdsSettings=()=>false;
let refreshQueue:Promise<any>=Promise.resolve();
// Bounded card thumbnails (Rust `thumb`). Action payloads omit them, so the last known one is reused.
const thumbs=new Map<string,string>();
const imageSource=(path:string)=>(window as any).__TAURI_INTERNALS__.convertFileSrc(path,'whispera-image');
const withPreview=(image:any, live:Set<string>)=>{
  live.add(image.imageId);
  image.preview=imageSource(image.imageId);
  const thumb=image.thumb||thumbs.get(image.imageId);
  if(thumb){thumbs.set(image.imageId,thumb);image.thumb=imageSource(`thumbnail:${image.imageId}`);}
};
const applyData=(data:any)=>{
  const live=new Set<string>();
  for(const item of data.items){
    const d=item.data;
    if(d.kind==='image')withPreview(d,live);
    if(d.kind==='image-collection')for(const image of d.images)withPreview(image,live);
  }
  for(const id of thumbs.keys())if(!live.has(id))thumbs.delete(id);
  state={...data,settings:{...state.settings,...(data.settings||{}),
    language:'es',hoverActivation:false,showEdgeLocationHint:false,showCopyIndicator:false,
    movePastedToTop:true,soundEffects:true,reduceMotion:true,backgroundColor:'#18181b'
  }};
  emit('Items',data.items);
  if(!holdsSettings())emit('Settings',state.settings);
  return state;
};
const refresh=()=>{const next=refreshQueue.then(async()=>{const data=await invoke('library_state',{revision:state.revision||null});if(data.unchanged)return state;return applyData(data);});refreshQueue=next.catch(()=>{});return next;};
const act=async(action:string,id:string|null=null,value:any=null)=>{const result=await invoke('library_action',{action,id,value});if(result&&Array.isArray(result.items)){applyData(result);}else{await refresh();}return result;};
const reqAction=async(action:string,req:any)=>act(action,req.id,req);
const api:any={loadState:refresh,getUpdateState:async()=>null,setPinned:(id:string,pinned:boolean)=>act('pin',id,pinned).then(()=>state.items),deleteItem:(id:string)=>act('delete',id).then(()=>state.items),deleteBatchItems:async(ids:string[])=>{if(ids.length)await act('delete-batch',null,ids);return state.items;},clearItems:()=>act('clear').then(()=>state.items),getFullText:async(id:string)=>state.items.find((i:any)=>i.id===id)?.data.text||'',copyItem:(id:string)=>act('copy',id),pasteItem:(id:string)=>act('paste',id).catch(e=>{toast(String(e));}),copySubitem:(req:any)=>reqAction('copy',req),pasteSubitem:(req:any)=>reqAction('paste',req).catch(e=>{toast(String(e));}),pasteEmoji:async()=>false,removeSubitem:async()=>{toast('Separá el elemento antes de eliminarlo.');return false;},splitItem:(req:any)=>act('split',req.id,req).then(()=>true),mergeItems:async(a:string,b:string)=>{try{await act('merge',a,b);return{ok:true};}catch(e){toast(String(e));return{ok:false,reason:'incompatible'};}},addFiles:(paths:string[])=>act('add',null,paths).then(()=>state.items),addItemData:async()=>{toast('Usá el portapapeles o el selector nativo.');return state.items;},updateSettings:async(patch:any)=>{const settings=await act('settings',null,patch);return {...settings,...state.settings};},refreshLaunchAtLogin:async()=>state.settings,getDisplays:async()=>[{id:1,bounds:{x:0,y:0,width:innerWidth,height:innerHeight},isPrimary:true,isCurrent:true,label:'Monitor actual'}],setInteractive:async()=>{},setPreviewMode:async()=>{},pauseHotkey:async()=>{},focusWindow:async()=>{},setInternalDrag:()=>{},broadcastTutorialStep:()=>{},prestageDrag:()=>{},startDrag:(req:any)=>{if(req.imageId||req.paths){toast('Separá primero el subelemento para arrastrarlo.');return;}void invoke('library_drag',{id:req.id}).catch(e=>toast(String(e))).finally(()=>emit('DragEnd'));},revealFile:async()=>{toast('Abrir ubicación todavía no conectado.');return false;},minimizeWindow:()=>invoke('library_toggle'),quitApp:()=>invoke('library_toggle'),checkForUpdatesManual:async()=>({status:'error',error:'El actualizador de Whispera todavía no está configurado.'}),installUpdate:async()=>toast('Actualizador de Whispera pendiente'),startUpdateDownload:async()=>toast('Actualizador de Whispera pendiente')};
for(const name of ['Items','Settings','Toggle','OpenSettings','DragEnd','InternalDrop','CursorEdge','Toast','CopyFlare','TutorialStep','UpdateAvailable','UpdateProgress','UpdateDownloaded'])api['on'+name]=(fn:Function)=>subscribe(name,fn);
window.edge=api;
(window as any).__previewFiles=new Proxy({}, {get:(_,path)=>{
  const source=String(path);
  return /\.(png|jpe?g|gif|webp|bmp|svg|avif|ico|tiff?)$/i.test(source)
    ? imageSource(source)
    : (window as any).__TAURI_INTERNALS__.convertFileSrc(source,'asset');
}});
document.getElementById('preview-controls')?.remove();
let refreshOnOpen=!(await refresh()).openRequested;
// Hydration reuses this snapshot; opening the shelf must not rewrite preferences.
api.loadState=async()=>state;
await import('../src/main');
const {useStore}=await import('../src/store/appStore');
const {suspendAudioContext}=await import('../src/lib/soundEffects');
holdsSettings=()=>Boolean(useStore.getState().sliderActive||useStore.getState().edgeTransition?.active);
const waitForShelfFrame=()=>new Promise<boolean>(resolve=>{
  let frame=0;
  const fallback=setTimeout(()=>{cancelAnimationFrame(frame);resolve(false);},180);
  frame=requestAnimationFrame(()=>{
    frame=requestAnimationFrame(()=>{clearTimeout(fallback);resolve(true);});
  });
});
let openingGeneration:number|undefined;
const surface=libraryWindow(invoke,()=>Array.from(document.querySelectorAll('.blade,.preview-flyout,.palette-popover,.split-dropzone,.clear-menu'))
  .filter(el=>getComputedStyle(el).visibility!=='hidden'&&getComputedStyle(el).display!=='none')
  .map(el=>el.getBoundingClientRect())
  .map(r=>({x:Math.max(0,r.x),y:Math.max(0,r.y),width:Math.min(innerWidth,r.right)-Math.max(0,r.x),height:Math.min(innerHeight,r.bottom)-Math.max(0,r.y)}))
  .filter(r=>r.width>0&&r.height>0),waitForShelfFrame);
const closePanel=()=>{
  useStore.setState({open:false,previewItemId:null,previewItemRect:null});
  return surface.close();
};
const surfaceError=(error:unknown)=>{void closePanel().catch(()=>{});toast(String(error));};
useStore.subscribe((next,previous)=>{
  if(previous.open&&!next.open){openingGeneration=undefined;void surface.close().catch(()=>{});}
  if(!previous.open&&next.open)void openSurface().catch(surfaceError);
});
const nativeListen=(event:string,callback:Function)=>invoke('plugin:event|listen',{event,target:{kind:'WebviewWindow',label:'library'},handler:(window as any).__TAURI_INTERNALS__.transformCallback(callback)});
async function openSurface(){
  const pending=openingGeneration??await invoke('library_window',{operation:'pending'});
  if(useStore.getState().open&&pending!==false)await surface.open(typeof pending==='number'?pending:undefined);
}
await nativeListen('library-open',({payload}:any={})=>{
  if(typeof payload==='number')openingGeneration=payload;
  refreshOnOpen=false;
  void refresh().catch(()=>{});
  window.dispatchEvent(new Event('panel:open-request'));
  if(useStore.getState().open)void openSurface().catch(surfaceError);
  else useStore.getState().setOpen(true);
});
await nativeListen('library-close',({payload}:any={})=>{
  if(typeof payload==='number'&&openingGeneration!==undefined&&payload<openingGeneration)return;
  openingGeneration=undefined;
  void closePanel().catch(()=>{});
});
// Subscribed only while the panel is open: a parked (suspended) WebView must not receive a
// script evaluation per clipboard copy. Every open refreshes against the Rust revision anyway.
let changesListener:Promise<number>|null=null;
const listenChanges=()=>{
  if(changesListener)return;
  const pending=nativeListen('library-changed',()=>{if(useStore.getState().open)void refresh().catch(()=>{});});
  changesListener=pending;
  pending.catch(()=>{if(changesListener===pending)changesListener=null;});
};
const unlistenChanges=()=>{
  const pending=changesListener;
  changesListener=null;
  if(pending)void pending.then(eventId=>{
    // Same order as @tauri-apps/api unlisten: drop the JS callback, then the Rust handler.
    try{(window as any).__TAURI_EVENT_PLUGIN_INTERNALS__?.unregisterListener?.('library-changed',eventId);}catch{}
    return invoke('plugin:event|unlisten',{event:'library-changed',eventId});
  }).catch(()=>{});
};
await nativeListen('tauri://drag-drop',async({payload}:any)=>{
  const point=payload.position;
  const element=document.elementFromPoint(point.x/devicePixelRatio,point.y/devicePixelRatio);
  const destination=element?.closest('[data-id]')?.getAttribute('data-id');
  const request=useStore.getState().internalDragReq;
  try {
    if(request&&destination&&destination!==request.id) await act('merge',request.id,destination);
    else if(request&&(request.imageId||request.paths)&&element?.closest('.split-dropzone')) await act('split',request.id,request);
    else if(!request) await act('add',null,payload.paths);
  } catch(e){toast(String(e));}
  useStore.getState().setInternalDragReq(null);emit('DragEnd');
});
const openIfRequested=async()=>{
  // A prewarmed panel hydrates hidden; only an explicit request (Alt+C, tray) opens it.
  try{
    const pending=await invoke('library_window',{operation:'pending'});
    if(pending!==false&&!useStore.getState().open){
      if(typeof pending==='number')openingGeneration=pending;
      window.dispatchEvent(new Event('panel:open-request'));
      useStore.getState().setOpen(true);
    }
  }catch{}
};
const ready=setInterval(()=>{if(useStore.getState().hydrated){clearInterval(ready);void openIfRequested();}},50);
// Event-driven surface region sync: reacts immediately when flyouts/popovers open or resize
// without 10 Hz forced layout reflows or 100 ms click-through blind windows.
let syncRaf=0;
const scheduleSurfaceSync=()=>{
  if(syncRaf||!useStore.getState().open)return;
  syncRaf=requestAnimationFrame(()=>{syncRaf=0;if(useStore.getState().open)void surface.sync().catch(surfaceError);});
};
let surfaceObservers: { disconnect(): void }[] = [];
// Flyouts are portaled to <body> and enter with a scale/translate animation, so the region
// measured mid-animation is smaller than the settled one. Watch <body> and resync once the
// motion and media layout settle.
let trailingSync:ReturnType<typeof setTimeout>|undefined;
const scheduleTrailingSync=()=>{
  scheduleSurfaceSync();
  if(trailingSync)clearTimeout(trailingSync);
  trailingSync=setTimeout(()=>{trailingSync=undefined;scheduleSurfaceSync();},320);
};
const settleEvents=['animationend','transitionend','loadedmetadata','resize'] as const;
const startSurfaceObservers=()=>{
  if(surfaceObservers.length)return;
  const rootEl=document.getElementById('root');
  if(!rootEl)return;
  const mo=new MutationObserver(scheduleTrailingSync);
  mo.observe(document.body,{childList:true,subtree:true,attributes:true,attributeFilter:['class','style']});
  const ro=new ResizeObserver(scheduleSurfaceSync);
  ro.observe(rootEl);
  settleEvents.forEach(type=>document.addEventListener(type,scheduleTrailingSync,true));
  const events={disconnect:()=>settleEvents.forEach(type=>document.removeEventListener(type,scheduleTrailingSync,true))};
  surfaceObservers=[mo,ro,events];
};
const stopSurfaceObservers=()=>{
  if(syncRaf){cancelAnimationFrame(syncRaf);syncRaf=0;}
  if(trailingSync){clearTimeout(trailingSync);trailingSync=undefined;}
  surfaceObservers.forEach(o=>o.disconnect());
  surfaceObservers=[];
};
let cursorBusy=false;
const whileOpen:[()=>void,number][]=[
  // Push `library-changed` drives immediate updates; gentle 15 s fallback avoids 1.5 s SQLite polling.
  [async()=>{if(busy)return;busy=true;try{await refresh();}catch(e){toast(String(e));}finally{busy=false;}},15000],
  [async()=>{if(cursorBusy)return;cursorBusy=true;try{const point=await invoke('library_cursor');if(point&&typeof point.x==='number')emit('CursorEdge',point);}catch{}finally{cursorBusy=false;}},100],
];
let settleTimers:ReturnType<typeof setTimeout>[]=[];
const clearSettleTimers=()=>{settleTimers.forEach(clearTimeout);settleTimers=[];};
const scheduleOpenSettle=()=>{
  clearSettleTimers();
  settleTimers=[
    setTimeout(scheduleSurfaceSync,250),
    setTimeout(scheduleSurfaceSync,500),
  ];
};
let openTimers:ReturnType<typeof setInterval>[]=[];
let audioPark:ReturnType<typeof setTimeout>|undefined;
const syncTimers=(open:boolean)=>{
  if(open===(openTimers.length>0))return;
  if(open){
    if(audioPark){clearTimeout(audioPark);audioPark=undefined;}
    listenChanges();
    if(refreshOnOpen){
      refreshOnOpen=false;
      void refresh().catch(()=>{});
    }
    startSurfaceObservers();scheduleSurfaceSync();scheduleOpenSettle();openTimers=whileOpen.map(([run,period])=>setInterval(run,period));
  }
  else{
    refreshOnOpen=true;
    clearSettleTimers();stopSurfaceObservers();openTimers.forEach(clearInterval);openTimers=[];unlistenChanges();
    // A running AudioContext keeps Chromium's audio thread ticking while hidden; let close sounds finish first.
    audioPark=setTimeout(()=>{audioPark=undefined;if(!useStore.getState().open)suspendAudioContext();},1500);
  }
};
useStore.subscribe(next=>syncTimers(next.open));
syncTimers(useStore.getState().open);
await nativeListen('library-cursor',({payload}:any)=>{
  if(useStore.getState().open||!payload||typeof payload.x!=='number')return;
  emit('CursorEdge',payload);
});
let nativeDragInFlight=false;
api.startDrag=(req:any)=>{
  if(nativeDragInFlight)return;
  nativeDragInFlight=true;
  useStore.setState({nativeDragActive:true,internalDragReq:req});
  void invoke('library_drag',{id:req.id,request:req}).catch(e=>toast(String(e))).finally(()=>{
    nativeDragInFlight=false;
    useStore.setState({nativeDragActive:false});
    useStore.getState().setInternalDragReq(null);
    emit('DragEnd');
  });
};
// A cancelled DOM drag must not release the longer-lived native OLE operation.
document.addEventListener('dragend',e=>{if(nativeDragInFlight)e.stopImmediatePropagation();},true);
api.removeSubitem=(req:any)=>act('remove-part',req.id,req).then(()=>true);
api.focusWindow=(focus:boolean)=>focus?invoke('library_window',{operation:'focus'}).catch(()=>{}):Promise.resolve();
api.minimizeWindow=closePanel;
api.quitApp=api.minimizeWindow;
api.openWhisperaUpdates=()=>invoke('open_updates');
api.revealFile=(path:string)=>{const item=state.items.find((i:any)=>i.data.paths?.includes(path)||i.data.imageId===path);return item?act('reveal',item.id,item.data.kind==='files'?{paths:[path]}:null):Promise.reject('Archivo inexistente');};
const staged=new Set<string>();
let staging=false;
api.prestageDrag=(req:any)=>{
  const key=JSON.stringify(req);
  if(staging||staged.has(key)||nativeDragInFlight)return;
  staging=true;
  void invoke('library_prepare_drag',{id:req.id,request:req}).then(()=>{
    staged.add(key);
    if(staged.size>32)staged.delete(staged.values().next().value!);
  }).catch(()=>{}).finally(()=>{staging=false;});
};
document.addEventListener('keydown',e=>{
  if(e.key!=='Escape'||e.defaultPrevented)return;
  const el=e.target as HTMLElement|null;
  if(el&&(el.tagName==='INPUT'||el.tagName==='TEXTAREA'||el.isContentEditable||el.closest('[data-hotkey-recording]')))return;
  void closePanel().catch(()=>{});
});
