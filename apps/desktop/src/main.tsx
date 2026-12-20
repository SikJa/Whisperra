import {startHeartbeat} from './ui-heartbeat';
import {applyAppTheme,AppThemePicker} from './app-theme';
import {BUNDLED_WALLPAPER,DEFAULT_APP_BACKGROUND,restoreAppTheme} from './app-theme-data';
import WhisperaSelect from './WhisperaSelect';
import UpdatesPanel, {useUpdates} from "./UpdatesPanel";
import {listen as listenUpdate} from "@tauri-apps/api/event";
import React, { Activity as RouteActivity, Suspense, useEffect, useLayoutEffect, useState, useRef } from "react";
import {useAutoSave,AutoSaveStatus} from './useAutoSave';
import { createRoot } from "react-dom/client";
import { Dialog, Modal, ModalOverlay } from "react-aria-components";
import { AudioLines, BookOpen, Palette, Keyboard, History, Activity, ArrowUpRight, Search, Plus, Trash2, Check, FileAudio, Repeat2, X, Paintbrush, Download, Settings2 } from "lucide-react";
import { CopyButton, SaveButton, SettingsSwitch } from "./ResourceControls";
import "@fontsource-variable/instrument-sans";
import ControlledFolder from "./ControlledFolder";
import IndicatorArtwork from "./IndicatorArtwork";
import {artworkColor, artworkModel, artworkModels} from "./artwork-models";
import PalettePanel from "./PalettePanel";
const RealisticFolder = React.lazy(() => import("./RealisticFolder"));
const VideoTrim = React.lazy(() => import('./VideoTrim'));
const RecorderPreview = React.lazy(() => import("./RecorderPreview"));
const Recorder = React.lazy(() => import("./Recorder"));
const FloatingRecorder = React.lazy(() => import("./FloatingRecorder"));
const FileImport = React.lazy(() => import('./FileImport'));
const FileConvert = React.lazy(() => import('./FileConvert'));
const ScreenRecorder = React.lazy(() => import('./ScreenRecorder'));
const ScreenOverlay = React.lazy(() => import('./ScreenCaptureViews').then(m => ({ default: m.ScreenOverlay })));
const ScreenIndicator = React.lazy(() => import('./ScreenCaptureViews').then(m => ({ default: m.ScreenIndicator })));
const ScreenInk = React.lazy(() => import('./ScreenEditor').then(m => ({ default: m.ScreenInk })));
const ScreenTools = React.lazy(() => import('./ScreenEditor').then(m => ({ default: m.ScreenTools })));
const ScreenHud = React.lazy(() => import('./ScreenEditor').then(m => ({ default: m.ScreenHud })));
const DocksPreview = React.lazy(() => import('./DocksPreview'));
const WhatsNewPreview = React.lazy(() => import('./whats-new/WhatsNewPreview'));
const ScreenFrozen = React.lazy(() => import('./ScreenFrozen'));
const SoundLab = React.lazy(() => import("./SoundLab"));
import SoundSettings from "./SoundSettings";
import WindowChrome from "./WindowChrome";
import SettingsSidebar from "./SettingsSidebar";
import { Pencil, Volume2, RotateCcw, Play, ChevronLeft, ChevronRight, ClipboardList as CopyButtonIcon } from 'lucide-react';
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { selectionHex } from "./palette";
import * as api from "./client";
import "./style.css";
import "./desktop.css";
import { SetupGate } from './Onboarding';
import { LocalEngine } from "./LocalEngine";
import { SttProviders, resolveActiveSttProfile } from "./SttProviders";
import { WhatsNewHost } from "./whats-new/WhatsNewHost";
import { MicrophoneSelect } from './MicrophoneSelect';
import { ShortcutSettings, CaptureHistory } from './CaptureSettings';
import LibrarySettings from './LibrarySettings';
import ApplicationSettings from './ApplicationSettings';
import { isMac } from './platform';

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
type Route = typeof routes[number]["id"];
const descriptions: Record<Route, string> = {
  transcription: "Tu voz, con tus preferencias.", dictionary: "Las palabras que tienen que salir bien.",
  'file-import': "Convertí un audio o video guardado en texto.",
  'file-convert': "Cambiá el formato de audio y video en tu equipo.",
  appearance: "Tus indicadores, a tu manera.",
  hotkey: "Dictado, video y capturas, cada uno con su combinación.", history: "Transcripciones, capturas y videos, en un lugar.",
  diagnostics: "El estado de Whispera.", updates: "Siempre al día, sin salir de la aplicación.",
  sounds: "Inicio y fin del dictado.",
  screen: "Seleccioná, marcá y pegá. Imagen o video, con tus atajos.",
  library: "Tu historial local de textos, imágenes, videos y archivos.",
  application: "Cómo se inicia Whispera en tu computadora.",
};

const defaultWallpaperUrl=new URL('./assets/wallpaper-default.webp',import.meta.url).href;

function SettingsApp({sidebarExpanded,onToggleSidebar,route,setRoute}:{sidebarExpanded:boolean;onToggleSidebar:()=>void;route:Route;setRoute:(route:Route)=>void}) {
  const updater=useUpdates();
  const [historyKind,setHistoryKind] = useState<'text'|'captures'>('text');
  const [data, setData] = useState<api.Snapshot>();
  const image=data?.settings.appBackgroundImage;
  const wallpaper=image===BUNDLED_WALLPAPER?defaultWallpaperUrl:image?(api.native?convertFileSrc(image,'whispera-wallpaper'):image):undefined;
  const hasSettings=data!==undefined;
  const theme=data?.settings.appTheme;
  const background=data?.settings.appBackground;
  const themeBackground=image&&background?.toLowerCase()!==DEFAULT_APP_BACKGROUND?undefined:background;
  useLayoutEffect(()=>{if(hasSettings)applyAppTheme(theme,themeBackground);},[hasSettings,theme,themeBackground]);
  const [importOpened,setImportOpened] = useState(route==='file-import');
  const [convertOpened,setConvertOpened] = useState(route==='file-convert');
  const fileTool = route==='file-import'||route==='file-convert';
  useEffect(()=>{
    if(route==='file-import')setImportOpened(true);
    if(route==='file-convert')setConvertOpened(true);
  },[route]);
  const mainContent=useRef<HTMLDivElement>(null);
  useLayoutEffect(()=>{if(fileTool)mainContent.current?.scrollTo({top:0});},[route]);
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
  const refresh = () => api.snapshot().then(value=>setData({...value,settings:{...value.settings,...dirty.current}}));
  useEffect(() => { refresh().catch(e => setMessage(String(e))); }, []);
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
    return()=>{alive=false;};
  },[route]);
  useEffect(()=>{if(!api.native)return;let alive=true;let off:(()=>void)|undefined;void listenUpdate('updater-open',()=>{if(alive)setRoute('updates');},{target:'main'}).then(remove=>{if(alive)off=remove;else remove();});return()=>{alive=false;off?.();};},[]);
  const run = async (work: () => Promise<unknown>, success: string) => {
    setBusy(true);
    try { await work(); await refresh(); setMessage(success); return true; }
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
  const artwork=artworkModel(data.settings.dictationArtwork);
  const appearanceColor=artwork.color(data.settings);
  const artworkIndex=artworkModels.indexOf(artwork);
  const changeArtwork=(direction:number)=>patch({dictationArtwork:artworkModels[(artworkIndex+direction+artworkModels.length)%artworkModels.length].id});
  const rules = data.rules.filter(r => `${r.source} ${r.target}`.toLowerCase().includes(search.toLowerCase()));
  const history = data.history.filter(r => r.text.toLowerCase().includes(search.toLowerCase()));
  const title = routes.find(r => r.id === route)!.name;
  function openTextHistory(item?:api.Transcript) {
    setSearch('');
    setMessage('');
    setHistoryKind('text');
    setSelected(item);
    setRoute('history');
  }

  return <div className="desktop-app" data-wallpaper={Boolean(wallpaper)}>
    {wallpaper&&<div className="settings-wallpaper" style={{'--wallpaper-dim':(data.settings.appBackgroundDim??74)/100} as React.CSSProperties} aria-hidden="true"><img src={wallpaper} alt="" draggable={false}/></div>}
    <WhatsNewHost version={updater.status.currentVersion} onOpenSettings={section=>setRoute(section)} />
    <SettingsSidebar items={routes} value={route} expanded={sidebarExpanded} onToggle={onToggleSidebar} count={data.rules.length} badges={{updates:updater.status.version?'Nueva':undefined}}
      onChange={id=>{setRoute(id as Route);setSearch('');setMessage('');}}
      brand={<a className="desktop-brand" href="?view=settings"><span className="brand-mark"><img src="/cristal/64x64.png" alt="" /></span><span className="brand-copy"><strong>Whispera</strong><small>Voz, capturas y video</small></span></a>}
      update={updater.status.version&&<button className="sidebar-update" aria-label="Actualización disponible" onClick={()=>setRoute('updates')}><Download size={16}/><span><strong>Actualización disponible</strong><small>Whispera {updater.status.version}</small></span><ArrowUpRight size={14}/></button>}
      footer={<div className="sidebar-bottom"><a className="recorder-link" href="?view=record" aria-label="Abrir o cerrar grabadora" aria-disabled={busy} onClick={e=>{if(api.native){e.preventDefault();if(!busy)void run(()=>invoke('toggle_recorder'),'');}}}><AudioLines size={18} /><span>Abrir grabadora</span><ArrowUpRight size={15} /></a></div>} />
    <div ref={mainContent} className="desktop-main" role="region" aria-label="Contenido de configuración" tabIndex={0}>
      <section className="desktop-content">
        <div className="page-heading"><div><h1>{title}</h1><p>{descriptions[route]}</p></div><AutoSaveStatus save={autosave}/></div>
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
        {route==='updates'&&<UpdatesPanel updater={updater}/>}
        {route==='application'&&<ApplicationSettings settings={data.settings} patch={patch}/>}
        {route === 'screen' && <Suspense fallback={null}><ScreenRecorder /></Suspense>}
        {route === 'library' && <LibrarySettings />}
        {route==='sounds'&&<SoundSettings settings={data.settings} patch={patch} onError={setMessage}/>}
        {route==='diagnostics'&&<><div className="form-row"><label htmlFor="watchdog">Recuperar interfaz sin respuesta</label><SettingsSwitch id="watchdog" label="Vigilancia de interfaz" checked={data.settings.watchdog} onChange={v=>patch({watchdog:v})}/></div><button disabled={!api.native||busy} onClick={()=>run(()=>invoke('restart_app'),'Reiniciando')}><RotateCcw size={16}/>Reiniciar Whispera</button></>}
        {route === "transcription" && (() => {
          const isLocal = (data.settings.transcriptionEngine ?? "groq") === "local";
          const activeProvider = resolveActiveSttProfile(data.settings);
          return <>
            <LocalEngine
              settings={data.settings}
              patch={patch}
              onError={setMessage}
              keyConfigured={providerReady ?? data.keyConfigured}
              activeProviderName={activeProvider.name}
            />
            <SttProviders
              settings={data.settings}
              patch={patch}
              keyConfigured={data.keyConfigured}
              onNotice={setMessage}
              onRefresh={refresh}
              onReadyChange={setProviderReady}
              savedVersion={savedVersion}
              compact={isLocal}
            />

            <h3>Voz e idioma</h3>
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

            <h3>Al terminar</h3>
            <div className="swift-group">
              <div className="form-row"><label htmlFor="copy">Copiar automáticamente<span>El texto queda en tu portapapeles.</span></label><SettingsSwitch id="copy" label="Copiar al finalizar" checked={data.settings.autoCopy} onChange={checked => patch({ autoCopy: checked })} /></div>
              <div className="form-row"><label htmlFor="paste">Pegar en el destino original</label><SettingsSwitch id="paste" label="Pegar al finalizar dictado" checked={data.settings.autoPaste} onChange={checked=>patch({autoPaste:checked})}/></div>
              <div className="form-row"><label htmlFor="spoken-formatting">Formato hablado offline<span>Convierte frases como «nuevo párrafo» o «nueva línea» sin IA.</span></label><SettingsSwitch id="spoken-formatting" label="Formato hablado offline" checked={Boolean(data.settings.spokenFormatting)} onChange={checked=>patch({spokenFormatting:checked})}/></div>
              <div className="form-row"><label htmlFor="smart-pause-chunking">Cortes inteligentes en dictados largos<span>Busca pausas naturales para no partir palabras en grabaciones largas con modelos locales.</span></label><SettingsSwitch id="smart-pause-chunking" label="Cortes inteligentes en dictados largos" checked={data.settings.smartPauseChunking ?? true} onChange={checked=>patch({smartPauseChunking:checked})}/></div>
              <div className="form-row"><label htmlFor="incremental">Transcribir mientras grabo</label><SettingsSwitch id="incremental" label="Transcripcion anticipada" checked={data.settings.incrementalTranscription} onChange={checked=>patch({incrementalTranscription:checked})}/></div>
              <div className="form-row"><label htmlFor="trim">Reducir silencios en el envío</label><SettingsSwitch id="trim" label="Recortar silencios" checked={data.settings.trimSilence} onChange={checked=>patch({trimSilence:checked})}/></div>
            </div>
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
          <AppThemePicker value={data.settings.appTheme} background={data.settings.appBackground} image={image} dim={data.settings.appBackgroundDim} onChange={appTheme=>patch({appTheme,appBackground:''})} onBackgroundChange={appBackground=>patch({appBackground,appBackgroundImage:''})} onImageChange={appBackgroundImage=>patch({appBackgroundImage})} onDimChange={appBackgroundDim=>patch({appBackgroundDim})}/>
          <hr className="appearance-divider"/>
          <h3 className="appearance-section">Carpeta de dictado</h3><p className="appearance-section-hint">La carpeta que aparece mientras dictás y transcribís.</p>
          <div className="artwork-picker" role="group" aria-label="Modelo de carpeta"><button className="artwork-arrow" aria-label="Modelo anterior" onClick={()=>changeArtwork(-1)}><ChevronLeft size={22}/></button><div className="appearance-preview">{data.settings.dictationArtwork==='realistic'?<Suspense fallback={<ControlledFolder color="black" customColor={data.settings.color} size="sm" visualState="rest" />}><RealisticFolder mode="demo" color={artworkColor(data.settings,'realistic')} fallback={<ControlledFolder color="black" customColor={data.settings.color} size="sm" visualState="rest" />}/></Suspense>:data.settings.dictationArtwork==='metallic'?<IndicatorArtwork kind="folder" original={data.settings.metallicOriginal??true} color={data.settings.metallicColor??'#ffffff'}/>:<ControlledFolder color="black" customColor={data.settings.color} size="sm" visualState="rest" />}</div><button className="artwork-arrow" aria-label="Modelo siguiente" onClick={()=>changeArtwork(1)}><ChevronRight size={22}/></button></div><div className="artwork-model-name" aria-live="polite">{artworkModels[artworkIndex].name}<small>{artworkIndex+1} / {artworkModels.length}</small></div>
          <div className="settings-list" aria-label="Ajustes de la carpeta">
            <div className="form-row"><label>Color de la carpeta<span>{artwork.colorHint}</span></label><div className="color-control">
              <button className="color-restore" aria-label={artwork.restore.label} title={artwork.restore.label} disabled={!artwork.restore.active(data.settings)} aria-hidden={!artwork.restore.active(data.settings)} tabIndex={artwork.restore.active(data.settings)?0:-1} data-active={artwork.restore.active(data.settings)} onClick={()=>patch(artwork.restore.patch(data.settings))}><RotateCcw size={15}/></button>
              <PalettePanel value={{ base: "black", hex: appearanceColor }} onChange={value => patch(artwork.patchColor(data.settings,selectionHex(value)))} />
            </div></div><div className="color-values"><span aria-hidden="true" style={{ background: appearanceColor }} /><code aria-label="Color actual">{appearanceColor.toUpperCase()}</code></div>
            <div className="form-row"><label htmlFor="recorder-scale">Tamaño de carpeta <span>{Math.round(data.settings.recorderScale*100)}%</span></label><div className="size-control"><input id="recorder-scale" type="range" min=".6" max="1.25" step=".05" value={data.settings.recorderScale} aria-valuetext={`${Math.round(data.settings.recorderScale*100)} %`} style={{'--range-progress':`${Math.max(0,Math.min(100,(data.settings.recorderScale-.6)/.65*100))}%`} as React.CSSProperties} onChange={e=>patch({recorderScale:Number(e.target.value)})}/><div className="size-control-limits"><span>Mín. 60 %</span><span>Máx. 125 %</span></div></div></div>
            <div className="form-row"><label htmlFor="placement">Posición de controles</label><WhisperaSelect id="placement" label="Posición de controles" value={data.settings.placement} onChange={placement=>patch({placement})} options={[{value:'right',label:'Derecha'},{value:'left',label:'Izquierda'},{value:'top',label:'Arriba'},{value:'bottom',label:'Abajo'}]}/></div>
            {artwork.pattern&&<div className="form-row"><label htmlFor="pattern">Movimiento de los papeles</label><WhisperaSelect id="pattern" label="Movimiento de los papeles" value={data.settings.pattern} onChange={pattern=>patch({pattern})} options={[{value:'wave',label:'Ola'},{value:'stairs',label:'Escalera'}]}/></div>}
          </div>
          <h3 className="settings-list-title">Otros indicadores</h3>
          <div className="settings-list" aria-label="Otros indicadores">
            <div className="form-row"><label>{isMac ? 'Icono de barra de menús' : 'Icono de bandeja'}<span>Cristal</span></label><div className="tray-samples"><span><img src="/cristal/16x16.png" width="16" height="16" alt="Icono 16 píxeles" />16 px</span><span><img src="/cristal/24x24.png" width="24" height="24" alt="Icono 24 píxeles" />24 px</span><span><img src="/cristal/32x32.png" width="32" height="32" alt="Icono 32 píxeles" />32 px</span></div></div>
          </div>
        </>}

        {route === "hotkey" && <ShortcutSettings voice={data.settings.hotkey} onSaved={()=>void refresh()}/>}

        {route === "history" && <><div className="history-tabs" role="group" aria-label="Tipo de historial"><button aria-pressed={historyKind==='text'} onClick={()=>setHistoryKind('text')}>Transcripciones</button><button aria-pressed={historyKind==='captures'} onClick={()=>setHistoryKind('captures')}>Capturas y videos</button></div><div className="history-pane" hidden={historyKind!=='captures'}><CaptureHistory/></div><div className="history-pane" hidden={historyKind!=='text'}><div className="list-toolbar"><label className="search-field"><Search size={16} /><input aria-label="Buscar transcripción" placeholder="Buscar en transcripciones" value={search} onChange={e => setSearch(e.target.value)} /></label><span>{history.length} elementos</span></div>{history.slice(0,historyLimit).map(item => <button className="history-row" key={item.id} onClick={() => {setSelected(item);setMessage('');}}><time>{new Date(item.timestamp).toLocaleString("es-AR")}</time><span>{item.text}</span><ArrowUpRight size={16} /></button>)}{history.length>historyLimit&&<button className="history-more" onClick={()=>setHistoryLimit(n=>n+50)}>Mostrar 50 más</button>}{!history.length && <div className="empty-state"><History size={26} /><h2>{search?'Sin coincidencias':'Sin transcripciones'}</h2><p>{search?'Probá con otra palabra.':'Tus próximos dictados van a aparecer acá.'}</p></div>}</div></>}

        {route === "diagnostics" && <><div className="diagnostic-line"><span>Interfaz</span><strong>React + Motion</strong><Check size={16} /></div><div className="diagnostic-line"><span>Motor nativo</span><strong>{api.native ? "Tauri / Rust" : "No conectado"}</strong></div><div className="diagnostic-line"><span>Motor activo</span><strong>{(data.settings.transcriptionEngine ?? "groq") === "local" ? `Local (${data.settings.localModel ?? "parakeet-v3"})` : resolveActiveSttProfile(data.settings).name}</strong></div><h3>Eventos</h3><pre className="log-view">{data.logs.join("\n") || "Sin eventos en esta sesión."}</pre></>}
        </div>
      </section>
    </div>
    <ModalOverlay className="modal-backdrop desktop-app-modal" isOpen={!!selected} isDismissable onOpenChange={open => { if (!open) setSelected(undefined); }}><Modal className="transcript-modal"><Dialog aria-label="Transcripción">{selected && <><div className="modal-heading"><h2>Transcripción</h2><button aria-label="Cerrar transcripción" onClick={() => setSelected(undefined)}><X size={18} /></button></div><textarea aria-label="Texto de transcripción" value={selected.text} onChange={e => setSelected({ ...selected, text: e.target.value })} /><div className="transcript-edit-actions"><CopyButton text={selected.text} /><SaveButton busy={busy} onSave={()=>run(()=>api.saveTranscript(selected.id,selected.text),'Cambios guardados en el historial')}/></div>{message&&<p role="status">{message}</p>}</>}</Dialog></Modal></ModalOverlay>
  </div>;
}

function SettingsRoot({initialRoute}:{initialRoute:Route}){
  const [route,setRoute]=useState(initialRoute);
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
  const [sidebarExpanded,setSidebarExpanded]=useState(()=>{
    try{const stored=localStorage.getItem('whispera.sidebar.expanded');return stored===null?window.innerWidth>640:stored==='true';}catch{return true;}
  });
  const toggleSidebar=()=>setSidebarExpanded(value=>{const next=!value;try{localStorage.setItem('whispera.sidebar.expanded',String(next));}catch{}return next;});
  // [ toggles the sidebar, except while typing.
  useEffect(()=>{const key=(e:KeyboardEvent)=>{const t=e.target as HTMLElement;if(e.key!=='['||e.ctrlKey||e.metaKey||e.altKey||t.closest('input,textarea,select,[role=listbox],.whispera-select,[contenteditable=true]'))return;e.preventDefault();toggleSidebar();};window.addEventListener('keydown',key);return()=>window.removeEventListener('keydown',key);},[]);
  return <div className="settings-window"><WindowChrome onError={setWindowError}/>{windowError&&<p role="alert" className="window-control-error">{windowError}</p>}<SetupGate><SettingsApp sidebarExpanded={sidebarExpanded} onToggleSidebar={toggleSidebar} route={route} setRoute={setRoute}/></SetupGate></div>;
}
const view=new URLSearchParams(location.search).get("view");
if(!view||['settings','import','updates'].includes(view)) {
  restoreAppTheme();
}
if(!view||['settings','import','updates'].includes(view))document.documentElement.dataset.settingsShell='true';
if (view?.startsWith('screen-')) document.documentElement.dataset.screenSelect = 'true';
if (view === "record") document.documentElement.dataset.floating = "true";
if(api.native&&view!=='screen-freeze'){ const stopHeartbeat=startHeartbeat(); import.meta.hot?.dispose(stopHeartbeat); }
createRoot(document.getElementById("root")!).render(
  <Suspense fallback={null}>
    {view === 'whats-new-preview' ? <WhatsNewPreview/> : view === 'docks-preview' ? <DocksPreview/> : view === 'video-trim' ? <VideoTrim/> : view === 'screen-freeze' ? <ScreenFrozen/> : view === 'screen-select' ? <ScreenOverlay /> : view === 'screen-ink' ? <ScreenInk/> : view === 'screen-hud' ? <ScreenHud/> : view === 'screen-tools' ? <ScreenTools/> : view === 'screen-indicator' ? <ScreenIndicator /> : view === "sounds" ? <SoundLab /> : view === "recorder" ? <RecorderPreview /> : view === "record" ? <FloatingRecorder /> : view === "details" ? <Recorder /> : <SettingsRoot initialRoute={view==='import'?'file-import':view==='updates'?'updates':'transcription'}/>}
  </Suspense>
);

import './plum-theme.css';
import './swift-settings.css';
