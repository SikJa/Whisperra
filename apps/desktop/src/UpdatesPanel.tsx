import { openWhatsNew } from "./whats-new/whats-new-store";
import {useEffect,useState} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {listen,type UnlistenFn} from '@tauri-apps/api/event';
import {Download,RefreshCw,ShieldCheck,LoaderCircle,Check,Sparkles,CircleAlert} from 'lucide-react';
import {native} from './client';
import './updates.css';

export type UpdateStatus={currentVersion:string;version:string|null;notes:string;phase:string;downloaded:number;total:number|null;error:string};
const initial:UpdateStatus={currentVersion:'',version:null,notes:'',phase:'idle',downloaded:0,total:null,error:''};
export function briefUpdateNotes(notes:string){
  const text=notes.replace(/^#{1,6}\s+.*$/gm,'').replace(/^\s*[-*]\s+/gm,'').replace(/\s+/g,' ').trim();
  if(text.length<=280)return text;
  const cut=text.slice(0,277);return cut.slice(0,cut.lastIndexOf(' ')>200?cut.lastIndexOf(' '):cut.length)+'…';
}
export function useUpdates(){
  const [status,setStatus]=useState(initial),[error,setError]=useState('');
  useEffect(()=>{
    if(!native)return;
    let alive=true,revision=0,remove:UnlistenFn|undefined;
    void(async()=>{
      const off=await listen<UpdateStatus>('updater-status',e=>{revision++;if(alive){setStatus(e.payload);if(!e.payload.error)setError('');}},{target:'main'});
      if(!alive){off();return;}remove=off;const requested=revision;
      const s=await invoke<UpdateStatus>('updater_status');if(alive&&revision===requested&&s)setStatus(s);
    })().catch(()=>{});
    return()=>{alive=false;remove?.();};
  },[]);
  const check=async()=>{setError('');try{const s=await invoke<UpdateStatus>('updater_check');if(s)setStatus(s);}catch(e){setError(String(e));}};
  const install=async()=>{setError('');try{await invoke('updater_install');}catch(e){setError(String(e));}};
  return {status,error,check,install};
}
export default function UpdatesPanel({updater}:{updater:ReturnType<typeof useUpdates>}){
  const {status,error,check,install}=updater;
  const busy=['checking','downloading','verifying','installing'].includes(status.phase);
  const progress=status.total?Math.min(100,Math.round(status.downloaded/status.total*100)):undefined;
  const stages=['downloading','verifying','installing'];
  const stage=stages.indexOf(status.phase);
  const megabytes=(bytes:number)=>`${(bytes/1048576).toLocaleString('es-AR',{maximumFractionDigits:1})} MB`;
  return <div className="updates-panel" data-updating={stage>=0}>
    <div className="form-row update-app-row"><img className="update-app-logo" src={"/whisperra-dog.svg"} alt=""/><div className="update-app-name"><h2>Whisperra {status.version&&<span className="update-versions">{status.currentVersion}<i aria-hidden="true">→</i><b>{status.version}</b></span>}</h2><p>Versión instalada: {status.currentVersion||'Vista previa'} · SikJa/Whispera</p></div><span className="update-state" data-state={stage>=0||status.phase==='checking'?'busy':status.version?'available':status.phase==='current'?'current':(error||status.error)?'error':'idle'}>{stage>=0||status.phase==='checking'?<LoaderCircle size={13} className="update-spinner"/>:status.version?<Sparkles size={13}/>:status.phase==='current'?<Check size={13}/>:(error||status.error)?<CircleAlert size={13}/>:null}{stage>=0?'Actualizando':status.phase==='checking'?'Buscando':status.version?'Nueva versión':status.phase==='current'?'Al día':(error||status.error)?'Sin conexión':'Automático'}</span><button className="update-whats-new" onClick={()=>openWhatsNew(status.currentVersion)}><Sparkles size={16}/>Ver novedades</button><button disabled={!native||busy} onClick={()=>void check()}><RefreshCw size={16}/>{status.phase==='checking'?'Buscando…':'Buscar actualizaciones'}</button></div>
    {status.version&&<div className="update-card"><span className="update-eyebrow"><Sparkles size={13}/>Novedades</span><h3>Disponible: {status.version}</h3><p>Conservamos tus atajos, configuración e historial.</p>{status.notes&&<div className="update-notes">{briefUpdateNotes(status.notes)}</div>}<button className="update-install" disabled={busy} onClick={()=>void install()}><Download size={17}/>{status.phase==='installing'?'Instalando…':status.phase==='verifying'?'Verificando…':status.phase==='downloading'?'Descargando…':'Actualizar y reiniciar'}</button></div>}
    {status.phase==='current'&&<p role="status" className="update-current-status">Ya tenés la última versión.</p>}
    {status.phase==='idle'&&<p>Whispera comprueba si hay una versión nueva al iniciar y cada media hora. Vos elegís cuándo instalarla.</p>}
    {stage>=0&&<div className="update-progress-card" role="status" aria-live="polite">
      <div className="update-progress-heading"><span className="update-progress-icon">{status.phase==='verifying'?<ShieldCheck size={22}/>:<LoaderCircle size={22} className="update-spinner"/>}</span><div><strong>{['Descargando actualización','Verificando el instalador','Instalando actualización'][stage]}</strong><p>{['Podés seguir usando Whispera mientras se descarga.','Comprobando la firma y la integridad del archivo.','Whispera se cerrará y volverá a abrirse.'][stage]}</p></div>{status.phase==='downloading'&&progress!==undefined&&<span className="update-percentage">{progress}%</span>}</div>
      {status.phase==='downloading'&&<><progress aria-label="Descarga de actualización" value={progress} max={100}/><div className="update-download-size">{megabytes(status.downloaded)}{status.total?` de ${megabytes(status.total)}`:''}</div></>}
      <ol className="update-stages">{['Descargar','Verificar','Instalar'].map((label,i)=><li key={label} data-state={i<stage?'done':i===stage?'active':'pending'} aria-current={i===stage?'step':undefined}><span>{i<stage?<Check size={12}/>:i+1}</span>{label}</li>)}</ol>
    </div>}
    {(error||status.error)&&<p className="update-error" role="alert">{error||status.error}</p>}
  </div>;
}
