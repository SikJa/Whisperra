const view=new URLSearchParams(location.search).get('view');
import WhisperaSelect from './WhisperaSelect';
import UpdatesPanel, {useUpdates} from "./UpdatesPanel";
import {listen as listenUpdate} from "@tauri-apps/api/event";
import React, { Activity as RouteActivity, Suspense, useEffect, useLayoutEffect, useState, useRef } from "react";
import {useAutoSave,AutoSaveStatus} from './useAutoSave';
const TranscriptDialog=React.lazy(()=>import('./settings/sections/TranscriptDialog'));
import { AudioLines, BookOpen, Palette, Keyboard, History, Activity, ArrowUpRight, Search, Plus, Trash2, Check, FileAudio, Repeat2, X, Download, Settings2 } from "lucide-react";
import { CopyButton, SaveButton, SettingsSwitch } from "./ResourceControls";
import "@fontsource-variable/instrument-sans";
import FolderPicker from './settings/sections/FolderPicker';
import { artworkOf } from './artwork-models';
import BackdropPicker, {SettingsBackdrop} from './settings/sections/BackdropPicker';
const FileImport = React.lazy(() => import('./FileImport'));
const FileConvert = React.lazy(() => import('./FileConvert'));
const ScreenRecorder = React.lazy(() => import('./ScreenRecorder'));
const SoundSettings=React.lazy(()=>import("./SoundSettings"));
import WindowChrome from "./WindowChrome";
import { Pencil, Volume2, RotateCcw, Play, ClipboardList as CopyButtonIcon } from 'lucide-react';
import { invoke } from "@tauri-apps/api/core";
import * as api from "./client";
import { SetupGate } from './Onboarding';
import { LocalEngine } from "./LocalEngine";
import { SttProviders, resolveActiveSttProfile } from "./SttProviders";
import { WhatsNewHost } from "./whats-new/WhatsNewHost";
import { MicrophoneSelect } from './MicrophoneSelect';
import { ShortcutSettings, CaptureHistory } from './CaptureSettings';
const LibrarySettings=React.lazy(()=>import('./LibrarySettings'));
const DictationOptions=React.lazy(()=>import('./dictation-options/DictationOptions'));
const ApplicationSettings=React.lazy(()=>import('./ApplicationSettings'));

const groups06:Partial<Record<Route,string[]>> = {
  transcription:['Motor y modelos','Voz e idioma','Comportamiento'],
  hotkey:['Generales','Dictado'],
  application:['Inicio y memoria','Almacenamiento','Pegado','Terminales y reglas']
};
import {EngineFields} from './settings/sections/EngineFields';
import QuickSettings from './settings/sections/QuickSettings';
const routes = [
  { id: "transcription", name: "Transcripción", icon: AudioLines, group: "Preferencias" },
  { id: "appearance", name: "Apariencia", icon: Palette },
  { id: "hotkey", name: "Atajos", icon: Keyboard },
  { id: "screen", name: "Capturas y video", icon: Play },
  { id: "file-import", name: "Transcribir archivo", icon: FileAudio },
  { id: "file-convert", name: "Convertir archivo", icon: Repeat2 },
  { id: "sounds", name: "Sonidos", icon: Volume2 },
  { id: "dictionary", name: "Diccionario personal", icon: BookOpen, group: "Tu espacio" },
  { id: "history", name: "Historial", icon: History },
  { id: "library", name: "Portapapeles", icon: CopyButtonIcon },
  { id: "application", name: "Aplicación", icon: Settings2, group: "Aplicación" },
  { id: "updates", name: "Actualizaciones", icon: Download },
  { id: "diagnostics", name: "Diagnóstico", icon: Activity },
] as const;
export type Route = typeof routes[number]["id"];
function SettingsApp({route,setRoute,home}:{route:Route;setRoute:(route:Route|'home')=>void;home:boolean}) {
  const demo = !api.native && view==='ajustes06';
  const [currentTab,setCurrentTab]=useState<{route:Route;index:number}>();
  const tab=currentTab?.route===route?currentTab.index:0;
  const setTab=(index:number)=>setCurrentTab({route,index});
  const groups=groups06[route];
  const updater=useUpdates();
  const [historyKind,setHistoryKind] = useState<'text'|'captures'>('text');
  const [data, setData] = useState<api.Snapshot>();
  const [importOpened,setImportOpened] = useState(route==='file-import');
  const [convertOpened,setConvertOpened] = useState(route==='file-convert');
  const fileTool = route==='file-import'||route==='file-convert';
  useEffect(()=>{
    if(route==='file-import')setImportOpened(true);
    if(route==='file-convert')setConvertOpened(true);
  },[route]);
  const mainContent=useRef<HTMLDivElement>(null);
  useLayoutEffect(()=>{mainContent.current?.scrollTo({top:0});mainContent.current?.querySelector('.desktop-content')?.scrollTo({top:0});},[route,tab,home]);
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);
  const [search, setSearch] = useState("");
  const [source, setSource] = useState("");
  const [target, setTarget] = useState("");
  const [editingRule, setEditingRule] = useState<string>();
  const [selected, setSelected] = useState<api.Transcript>();
  const [historyLimit,setHistoryLimit]=useState(50);
  const dirty=useRef<Partial<api.Settings>>({});
  const [providerReady,setProviderReady]=useState<boolean>();
  const [savedVersion,setSavedVersion]=useState(0);
  const autosave=useAutoSave<Partial<api.Settings>>(async edit=>{
    await api.saveSettings({...await api.readSettings(),...edit});
    for(const name of Object.keys(edit) as (keyof api.Settings)[])if(dirty.current[name]===edit[name])delete dirty.current[name];
    setSavedVersion(v=>v+1);
  });
  // Opening settings must not wait for the keyring or deserialize the full history.
  const refresh = async () => {
    if(!api.native){
      const snapshot=await api.snapshot();
      setData({...snapshot,settings:{...snapshot.settings,...dirty.current}});
      return;
    }
    const settings=await api.readSettings();
    setData(previous=>({
      rules:[],history:[],logs:[],keyConfigured:false,native:true,...previous,
      settings:{...settings,...dirty.current}
    }));
  };
  useEffect(()=>{void refresh().catch(e=>setMessage(String(e)))},[]);
  useEffect(()=>{
    if(!api.native||route!=='diagnostics')return;
    let live=true;
    void api.snapshot().then(({logs})=>{
      if(live)setData(d=>d?{...d,logs}:d)
    }).catch(e=>{if(live)setMessage(String(e))});
    return ()=>{live=false};
  },[route]);
  useEffect(()=>{setHistoryLimit(50);},[route,search]);
  useEffect(() => {
    if (route !== 'dictionary') return;
    let alive = true;
    const reload = () => void api.readRules().then(rules => {
      if (alive) setData(data => data ? { ...data, rules } : data);
    }).catch(error => { if (alive) setMessage(String(error)); });
    reload();
    window.addEventListener('focus', reload);
    return () => { alive = false; window.removeEventListener('focus', reload); };
  }, [route]);
  useEffect(()=>{
    if(route!=='history'||!api.native)return;let alive=true;
    void invoke<api.Transcript[]>('read_history').then(history=>{if(alive)setData(d=>d?{...d,history}:d);}).catch(e=>{if(alive)setMessage(String(e));});
    return()=>{alive=false;setData(d=>d?.history.length?{...d,history:[]}:d);};
  },[route]);
  useEffect(()=>{if(!api.native)return;let alive=true;let off:(()=>void)|undefined;void listenUpdate('updater-open',()=>{if(alive)setRoute('updates');},{target:'main'}).then(remove=>{if(alive)off=remove;else remove();});return()=>{alive=false;off?.();};},[]);
  const run = async (work: () => Promise<unknown>, success: string) => {
    setBusy(true);
    try {
      await work();
      if(api.native&&route==='dictionary'){
        const rules=await api.readRules();
        setData(d=>d?{...d,rules}:d);
      }else if(api.native&&route==='history'){
        const history=await invoke<api.Transcript[]>('read_history');
        setData(d=>d?{...d,history}:d);
      }else if(!home)await refresh();
      setMessage(success);
      return true;
    }
    catch (error) {
      if (route === 'dictionary') {
        try { const rules = await api.readRules(); setData(data => data ? { ...data, rules } : data); }
        catch { /* Preserve the last loaded rules if refreshing also fails. */ }
      }
      setMessage(String(error)); return false;
    } finally { setBusy(false); }
  };
  if (!data) return <div className="desktop-loading" role="status">{message || "Cargando configuración…"}</div>;
  const patch = (change: Partial<api.Settings>) => {dirty.current={...dirty.current,...change};autosave.queue({...dirty.current});setData(d=>d?{...d,settings:{...d.settings,...change}}:d);};
  const rules = route==='dictionary'?data.rules.filter(r => (r.source+' '+r.target).toLowerCase().includes(search.toLowerCase())):[];
  const history = route==='history'?data.history.filter(r => r.text.toLowerCase().includes(search.toLowerCase())):[];
  const title = routes.find(r => r.id === route)!.name;
  function openTextHistory(item?:api.Transcript) {
    setSearch('');
    setMessage('');
    setHistoryKind('text');
    setSelected(item);
    setRoute('history');
  }

  const navigate = (id: Route | 'home', index=0) => {
    setCurrentTab(id==='home'?undefined:{route:id,index});
    setSearch('');
    setRoute(id);
    setSearch('');
    setMessage('');
    mainContent.current?.querySelector(".desktop-content")?.scrollTo({top:0});
  };
  return <div className="desktop-app wr06" data-page={home?"home":route}>
    <SettingsBackdrop settings={data.settings}/>
    {!demo&&<WhatsNewHost version={updater.status.currentVersion} onOpenSettings={section=>navigate(section)}/>}
    <QuickSettings data={data} routes={routes} patch={patch} active={home?"home":route}
      navigate={navigate} update={updater.status.version} openRecorder={api.native?()=>void run(()=>invoke("toggle_recorder"),""):undefined} onHotkeysSaved={()=>void refresh()} status={<>{autosave.error&&<AutoSaveStatus save={autosave}/>}{home&&message&&<p role="status">{message}</p>}</>}/>
    <div hidden={home} style={home?{display:"none"}:undefined} ref={mainContent} className="desktop-main" role="region" aria-label="Contenido de configuración" tabIndex={0}>
      <section className="desktop-content">
        <div className="page-heading"><div><h1>{title}</h1></div>{autosave.error&&<AutoSaveStatus save={autosave}/>}</div>
        {!home&&groups&&<div role="group" aria-label={title} className="q-subtabs">{groups.map((name,index)=><button key={name} aria-pressed={index===tab} onClick={()=>setTab(index)}>{name}</button>)}</div>}
        {message && !fileTool && <div className="notice" role="status">{message}<button aria-label="Cerrar aviso" onClick={() => setMessage("")}><X size={14} /></button></div>}
        {(route==='file-import'||importOpened)&&<RouteActivity mode={route==='file-import'?'visible':'hidden'}>
          <Suspense fallback={<p role="status">Cargando importación…</p>}>
            <FileImport onOpenHistory={openTextHistory}/>
          </Suspense>
        </RouteActivity>}
        {(route==='file-convert'||convertOpened)&&<RouteActivity mode={route==='file-convert'?'visible':'hidden'}>
          <Suspense fallback={<p role="status">Cargando conversión…</p>}>
            <FileConvert/>
          </Suspense>
        </RouteActivity>}
        <div className="settings-section" key={route}>
        {!home&&<Suspense fallback={<p role="status">Cargando…</p>}>
        {route==='updates'&&<UpdatesPanel updater={updater}/>}
        {route==='application'&&<ApplicationSettings section={tab} settings={data.settings} patch={patch}/>}
        {route === 'screen' && <Suspense fallback={null}><ScreenRecorder compact /></Suspense>}
        {route === 'library' && <LibrarySettings />}
        {route==='sounds'&&<SoundSettings settings={data.settings} patch={patch} onError={setMessage}/>}
        {route==='diagnostics'&&<><div className="form-row"><label htmlFor="watchdog">Recuperar interfaz sin respuesta</label><SettingsSwitch id="watchdog" label="Vigilancia de interfaz" checked={data.settings.watchdog} onChange={v=>patch({watchdog:v})}/></div><button disabled={!api.native||busy} onClick={()=>run(()=>invoke('restart_app'),'Reiniciando')}><RotateCcw size={16}/>Reiniciar Whispera</button></>}
        {route === "transcription" && (() => {
          const isLocal = (data.settings.transcriptionEngine ?? "groq") === "local";
          const activeProvider = resolveActiveSttProfile(data.settings);
          return <>
            {(tab===0)&&<><LocalEngine
              settings={data.settings}
              patch={patch}
              onError={setMessage}
              keyConfigured={providerReady ?? data.keyConfigured}
              activeProviderName={activeProvider.name}
            />
            {demo&&<div className="q-engine-detail"><EngineFields settings={data.settings} patch={patch} detail/></div>}
            <div className="engine-providers" data-mode={isLocal?'backup':'cloud'}>
              <SttProviders settings={data.settings} patch={patch} keyConfigured={data.keyConfigured} onNotice={setMessage} onRefresh={refresh} onReadyChange={setProviderReady} savedVersion={savedVersion} compact={isLocal}/>
            </div></>}

            {(tab===1)&&<><h3>Voz e idioma</h3>
            <div className="swift-group">
              <div className="form-row"><label htmlFor="language">Idioma del audio</label><WhisperaSelect id="language" label="Idioma del audio" value={data.settings.language} onChange={language=>patch({language})} options={[{value:'es',label:'Español'},{value:'en',label:'English'},{value:'pt',label:'Português'},{value:'auto',label:'Detectar automáticamente'}]}/></div>
              <MicrophoneSelect value={data.settings.microphone ?? ""} onChange={microphone => patch({ microphone })} />
              <div className="form-row">
                <label htmlFor="auto-stop">
                  Corte automático por silencio
                  <span>Detiene la grabación al quedar en silencio después de hablar.</span>
                </label>
                <WhisperaSelect
                  id="auto-stop"
                  label="Corte automático por silencio"
                  value={String(data.settings.autoStopSecs ?? 0)}
                  onChange={v => patch({ autoStopSecs: Number(v) })}
                  options={[
                    { value: "0", label: "Apagado (manual)" },
                    { value: "1.5", label: "1,5 segundos" },
                    { value: "2.5", label: "2,5 segundos" },
                    { value: "4", label: "4 segundos" },
                    { value: "6", label: "6 segundos" },
                  ]}
                />
              </div>
            </div>

            </>}
            {(tab===2)&&<><h3>Al terminar</h3>
            <div className="swift-group">
              <div className="form-row"><label htmlFor="copy">Copiar automáticamente<span>El texto queda en tu portapapeles.</span></label><SettingsSwitch id="copy" label="Copiar al finalizar" checked={data.settings.autoCopy} onChange={checked => patch({ autoCopy: checked })} /></div>
              <div className="form-row"><label htmlFor="paste">Pegar en el destino original</label><SettingsSwitch id="paste" label="Pegar al finalizar dictado" checked={data.settings.autoPaste} onChange={checked=>patch({autoPaste:checked})}/></div>
              <div className="form-row"><label htmlFor="spoken-formatting">Formato hablado offline<span>Convierte frases como «nuevo párrafo» o «nueva línea» sin IA.</span></label><SettingsSwitch id="spoken-formatting" label="Formato hablado offline" checked={Boolean(data.settings.spokenFormatting)} onChange={checked=>patch({spokenFormatting:checked})}/></div>
              <div className="form-row"><label htmlFor="smart-pause-chunking">Cortes inteligentes en dictados largos<span>Busca pausas naturales para no partir palabras en grabaciones largas con modelos locales.</span></label><SettingsSwitch id="smart-pause-chunking" label="Cortes inteligentes en dictados largos" checked={data.settings.smartPauseChunking ?? true} onChange={checked=>patch({smartPauseChunking:checked})}/></div>
              <div className="form-row"><label htmlFor="incremental">Transcribir mientras grabo</label><SettingsSwitch id="incremental" label="Transcripcion anticipada" checked={data.settings.incrementalTranscription} onChange={checked=>patch({incrementalTranscription:checked})}/></div>
              <div className="form-row"><label htmlFor="trim">Reducir silencios en el envío</label><SettingsSwitch id="trim" label="Recortar silencios" checked={data.settings.trimSilence} onChange={checked=>patch({trimSilence:checked})}/></div>
            </div>
            <><h3>Capturas</h3><Suspense fallback={null}><ScreenRecorder compact copyOnly/></Suspense></>
            </>}
          </>;
        })()}

        {route === "dictionary" && <>
          <div className="list-toolbar"><label className="search-field"><Search size={16} /><input aria-label="Buscar corrección" placeholder="Buscar palabra o sustitución" value={search} onChange={e => setSearch(e.target.value)} /></label><span>{data.rules.length} reglas</span></div>
          <form className="dictionary-add" onSubmit={e => { e.preventDefault(); if (!busy && source.trim() && target.trim()) run(async () => { const updated={id:editingRule??crypto.randomUUID(),source:source.trim(),target:target.trim(),enabled:data.rules.find(r=>r.id===editingRule)?.enabled??true}; await api.saveRules(editingRule?data.rules.map(r=>r.id===editingRule?updated:r):[...data.rules,updated], data.rules); setSource(""); setTarget(""); setEditingRule(undefined); }, "Corrección guardada"); }}><input aria-label="Palabra detectada" placeholder="Palabra detectada" value={source} onChange={e => setSource(e.target.value)} required /><span>→</span><input aria-label="Corrección" placeholder="Corrección" value={target} onChange={e => setTarget(e.target.value)} required /><button aria-label={editingRule?'Guardar corrección':'Agregar corrección'} disabled={busy}>{editingRule?<Check size={18}/>:<Plus size={18} />}</button></form>
          {editingRule&&<button className="text-link" onClick={()=>{setEditingRule(undefined);setSource('');setTarget('');}}>Cancelar edición</button>}
          <div className="table-head"><span>DETECTADO</span><span>REEMPLAZAR POR</span><span>ACTIVA</span></div>
          {rules.length > 0 && <div className="swift-group">{rules.map(rule => <div className="rule-row" key={rule.id}><span>{rule.source}</span><strong>{rule.target}</strong><input type="checkbox" aria-label={`Activar ${rule.source}`} disabled={busy} checked={rule.enabled} onChange={e => run(() => api.saveRules(data.rules.map(r => r.id === rule.id ? { ...r, enabled: e.target.checked } : r), data.rules), "Regla actualizada")} /><div className="rule-tools"><button aria-label={`Editar ${rule.source}`} disabled={busy} onClick={()=>{setEditingRule(rule.id);setSource(rule.source);setTarget(rule.target);}}><Pencil size={15}/></button><button aria-label={`Eliminar ${rule.source}`} disabled={busy} onClick={() => run(() => api.saveRules(data.rules.filter(r => r.id !== rule.id), data.rules), "Regla eliminada")}><Trash2 size={15} /></button></div></div>)}</div>}
          {!rules.length && <div className="empty-state"><BookOpen size={25} /><h2>Sin correcciones</h2><p>Los nombres y términos guardados aparecerán aquí.</p></div>}
        </>}

        {route === "appearance" && <>
          <FolderPicker settings={data.settings} patch={patch} live/>
          <div className="settings-list" aria-label="Ajustes de la carpeta">
            <div className="form-row"><label htmlFor="recorder-scale">Tamaño <span>{Math.round(data.settings.recorderScale*100)}%</span></label><div className="size-control"><input id="recorder-scale" type="range" min=".6" max="1.25" step=".05" value={data.settings.recorderScale} aria-valuetext={`${Math.round(data.settings.recorderScale*100)} %`} style={{'--range-progress':`${Math.max(0,Math.min(100,(data.settings.recorderScale-.6)/.65*100))}%`} as React.CSSProperties} onChange={e=>patch({recorderScale:Number(e.target.value)})}/><div className="size-control-limits"><span>Mín. 60 %</span><span>Máx. 125 %</span></div></div></div>
            {artworkOf(data.settings)!=='pill'&&<div className="form-row"><label htmlFor="placement">Posición de controles</label><WhisperaSelect id="placement" label="Posición de controles" value={data.settings.placement} onChange={placement=>patch({placement})} options={[{value:'right',label:'Derecha'},{value:'left',label:'Izquierda'},{value:'top',label:'Arriba'},{value:'bottom',label:'Abajo'}]}/></div>}
            {!['metallic','pill'].includes(artworkOf(data.settings))&&<div className="form-row"><label htmlFor="pattern">Movimiento de los papeles</label><WhisperaSelect id="pattern" label="Movimiento de los papeles" value={data.settings.pattern} onChange={pattern=>patch({pattern})} options={[{value:'wave',label:'Ola'},{value:'stairs',label:'Escalera'}]}/></div>}
          </div>
          <BackdropPicker settings={data.settings} patch={patch}/>
        </>}

        {route === "hotkey" && (tab===1?<DictationOptions section="keys"/>:<ShortcutSettings voice={data.settings.hotkey} onSaved={()=>void refresh()}/>)}

        {route === "history" && <><div className="history-tabs" role="group" aria-label="Tipo de historial"><button aria-pressed={historyKind==='text'} onClick={()=>setHistoryKind('text')}>Transcripciones</button><button aria-pressed={historyKind==='captures'} onClick={()=>setHistoryKind('captures')}>Capturas y videos</button></div><div className="history-pane" hidden={historyKind!=='captures'}><CaptureHistory/></div><div className="history-pane" hidden={historyKind!=='text'}><div className="list-toolbar"><label className="search-field"><Search size={16} /><input aria-label="Buscar transcripción" placeholder="Buscar en transcripciones" value={search} onChange={e => setSearch(e.target.value)} /></label><span>{history.length} elementos</span></div>{history.slice(0,historyLimit).map(item => <button className="history-row" key={item.id} onClick={() => {setSelected(item);setMessage('');}}><time>{new Date(item.timestamp).toLocaleString("es-AR")}</time><span>{item.text}</span><ArrowUpRight size={16} /></button>)}{history.length>historyLimit&&<button className="history-more" onClick={()=>setHistoryLimit(n=>n+50)}>Mostrar 50 más</button>}{!history.length && <div className="empty-state"><History size={26} /><h2>{search?'Sin coincidencias':'Sin transcripciones'}</h2><p>{search?'Probá con otra palabra.':'Tus próximos dictados van a aparecer acá.'}</p></div>}</div></>}

        {route === "diagnostics" && <><div className="diagnostic-line"><span>Interfaz</span><strong>React + Motion</strong><Check size={16} /></div><div className="diagnostic-line"><span>Motor nativo</span><strong>{api.native ? "Tauri / Rust" : "No conectado"}</strong></div><div className="diagnostic-line"><span>Motor activo</span><strong>{(data.settings.transcriptionEngine ?? "groq") === "local" ? `Local (${data.settings.localModel ?? "parakeet-v3"})` : resolveActiveSttProfile(data.settings).name}</strong></div><h3>Eventos</h3><pre className="log-view">{data.logs.join("\n") || "Sin eventos en esta sesión."}</pre></>}
        </Suspense>}
        </div>
      </section>
    </div>
    {selected&&<Suspense fallback={null}><TranscriptDialog onClose={()=>setSelected(undefined)}><div className="modal-heading"><h2>Transcripción</h2><button aria-label="Cerrar transcripción" onClick={() => setSelected(undefined)}><X size={18} /></button></div><textarea aria-label="Texto de transcripción" value={selected.text} onChange={e => setSelected({ ...selected, text: e.target.value })} /><div className="transcript-edit-actions"><CopyButton text={selected.text} /><SaveButton busy={busy} onSave={()=>run(()=>api.saveTranscript(selected.id,selected.text),'Cambios guardados en el historial')}/></div>{message&&<p role="status">{message}</p>}</TranscriptDialog></Suspense>}
  </div>;
}

export default function SettingsRoot({initialRoute}:{initialRoute:Route|'home'}){
  const [route,setRoute]=useState<Route|'home'>(initialRoute);
  useEffect(()=>{
    if(!api.native)return;
    let active=true;
    let unlisten:(()=>void)|undefined;
    void listenUpdate('file-import-open',()=>{if(active)setRoute('file-import');},{target:'main'}).then(remove=>{
      if(active)unlisten=remove;else remove();
    }).catch(error=>console.error(error));
    return()=>{active=false;unlisten?.();};
  },[]);
  const [windowError,setWindowError]=useState('');
  const app=<SettingsApp home={route==='home'} route={route==='home'?'transcription':route} setRoute={setRoute}/>;
  if(view==='ajustes06'&&!api.native)return app;
  return <div className="settings-window"><WindowChrome onError={setWindowError}/>{windowError&&<p role="alert" className="window-control-error">{windowError}</p>}<SetupGate>{app}</SetupGate></div>;
}
