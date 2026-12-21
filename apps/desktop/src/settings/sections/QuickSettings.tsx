import {invoke} from '@tauri-apps/api/core'
import {useEffect,useState,useLayoutEffect,useRef,type ReactNode} from 'react'
import {Download,Mic,ChevronRight,Languages,ArrowLeft,Check,LayoutGrid} from 'lucide-react'
import type {Route} from '../../SettingsRoot'
import {native} from '../../client'
import type {Snapshot, Settings} from '../../client'
import {resolveActiveSttProfile} from '../../SttProviders'
import ChoiceMenu from '../../shared/ui/ChoiceMenu'
import FolderPicker from './FolderPicker'
import MicTest from './MicTest'
import HomeDictionary from './HomeDictionary'
import HomeMetrics from './HomeMetrics'
import {ShortcutSettings} from '../../CaptureSettings'
import {SettingsSwitch} from '../../ResourceControls'
import './quick.css'

import {EngineFields,models} from './EngineFields'
function HomeTabs({tools,select}:{tools:boolean;select:(value:boolean)=>void}){
  const bar=useRef<HTMLDivElement>(null)
  const mounted=useRef(false)
  useLayoutEffect(()=>{
    const node=bar.current!
    const pill=node.querySelector<HTMLElement>('.t-tabs-pill')!
    const tab=node.querySelector<HTMLElement>('[aria-pressed=true]')!
    const place=(animate:boolean)=>{
      const prev=pill.style.transition
      if(!animate)pill.style.transition='none'
      pill.style.transform='translateX('+tab.offsetLeft+'px)'
      pill.style.width=tab.offsetWidth+'px'
      if(!animate){void pill.offsetWidth;pill.style.transition=prev}
    }
    place(mounted.current)
    mounted.current=true
    const resize=()=>place(false)
    window.addEventListener('resize',resize)
    return ()=>window.removeEventListener('resize',resize)
  },[tools])
  return <div className="q-tabs t-tabs" ref={bar}>
    <span className="t-tabs-pill" aria-hidden="true"/>
    <button className="t-tab" aria-pressed={!tools} onClick={()=>select(false)}>Dictado</button>
    <button className="t-tab" aria-pressed={tools} onClick={()=>select(true)}>Herramientas</button>
  </div>
}
interface Props {
  data:Snapshot
  routes:readonly {id:Route;name:string;icon:React.ElementType}[]
  active:Route|'home'
  navigate:(route:Route|'home',tab?:number)=>void
  patch:(settings:Partial<Settings>)=>void
  status:ReactNode
  update:string|null
  openRecorder?:()=>void
  onHotkeysSaved?:()=>void
}

// One line per section so hovering the rail explains where each icon goes.
const RAIL_HINTS:Record<string,string>={
  home:'Volvé a la pantalla principal.',
  dictation:'Motor, comportamiento, atajos y diccionario del dictado.',
  transcription:'Elegí el motor de voz (nube o local), el modelo y el idioma.',
  appearance:'Carpeta de grabación, su color, tamaño y el fondo de la ventana.',
  hotkey:'Teclas para dictar, grabar video, capturar y abrir el portapapeles.',
  screen:'Audio y color del recuadro para capturas y videos.',
  'file-import':'Pasá a texto un audio o video que ya tengas.',
  'file-convert':'Convertí audio, video o imágenes a otro formato.',
  sounds:'Sonidos al empezar y terminar de dictar, y su volumen.',
  updates:'Hay una versión nueva de Whispera lista para instalar.',
  all:'Todas las secciones: historial, portapapeles, aplicación, diagnóstico y más.'
}
type RailTip={name:string;hint:string;y:number}
function useRailTip(){
  const [tip,setTip]=useState<RailTip|null>(null)
  const show=(name:string,key:string)=>(event:{currentTarget:HTMLElement})=>{
    const box=event.currentTarget.getBoundingClientRect()
    setTip({name,hint:RAIL_HINTS[key]??'',y:box.top+box.height/2})
  }
  const hide=()=>setTip(null)
  const bind=(name:string,key:string)=>({onPointerEnter:show(name,key),onPointerLeave:hide,onFocus:show(name,key),onBlur:hide,'aria-label':name})
  const node=tip&&<div className="q-rail-tip" role="tooltip" style={{top:tip.y}} key={tip.name}><strong>{tip.name}</strong>{tip.hint&&<span>{tip.hint}</span>}</div>
  return {bind,node,hide}
}

export default function QuickSettings({data,routes,active,navigate,patch,status,update,openRecorder,onHotkeysSaved}:Props){
  const [tools,setTools]=useState(false)
  const rail=useRailTip()

  const s=data.settings
  const local=s.transcriptionEngine==='local'
  const provider=resolveActiveSttProfile(s)
  const home=active==='home'
  const [catalog,setCatalog]=useState<typeof models>([])
  const showCatalog=native&&home&&!tools&&local
  useEffect(()=>{
    if(!showCatalog)return
    let live=true
    void invoke<{models:{id:string;name:string;installed:boolean}[]}>('local_models').then(result=>{
      if(live)setCatalog(result.models.filter(m=>m.installed).map(m=>({
        value:m.id,label:m.name,brand:models.find(item=>item.value===m.id)?.brand??'local'
      })))
    }).catch(()=>{if(live)setCatalog([])})
    return ()=>{live=false}
  },[showCatalog,s.modelsDir])
  const localModels=native?catalog:models
  const selected=s.localModel||models[0].value
  const model=localModels.find(m=>m.value===selected)??models.find(m=>m.value===selected)??{value:selected,label:selected,brand:'local'}
  function openTools(show:boolean){setTools(show);navigate('home')}
  const controls=[
    ['autoPaste','Pegar al terminar',s.autoPaste],
    ['autoCopy','Copiar al portapapeles',s.autoCopy],
    ['smartPauseChunking','Detectar pausas',s.smartPauseChunking??true],
    ['sounds','Sonidos de grabación',s.sounds],
    ['lowMemoryMode','Modo liviano (RAM)',s.lowMemoryMode??false]
  ] as const
  return <>
    <nav className="q-rail" aria-label="Navegación principal" onScroll={rail.hide}>
      <button {...rail.bind('Inicio','home')} onClick={()=>openTools(false)}><img src="/whisperra-dog.svg" alt=""/></button>
      <button {...rail.bind('Dictado','dictation')} aria-current={home&&!tools?'page':undefined} onClick={()=>openTools(false)}><Mic/></button>
      {routes.filter(r=>!['diagnostics','updates','application','library','history','dictionary'].includes(r.id)).map(({id,name,icon:Icon})=><button key={id} {...rail.bind(name,id)} aria-current={active===id?'page':undefined} onClick={()=>navigate(id)}><Icon size={17}/></button>)}
      {update&&<button {...rail.bind('Actualización '+update,'updates')} onClick={()=>navigate('updates')}><Download/></button>}
      <button {...rail.bind('Todas las secciones','all')} aria-current={home&&tools?'page':undefined} onClick={()=>openTools(true)}><LayoutGrid/></button>
    </nav>
    {rail.node}
    {home ? <div className="q-main" role="main">
      <div className="q-head">
        <div><h1>Whisperra</h1><span>{local?'Local · '+model.label:'Nube · '+provider.name}</span></div>
        <HomeTabs tools={tools} select={setTools}/>
      </div>{status}
      {tools ? <section className="q-tools" aria-label="Todas las secciones">
        {routes.map(({id,name,icon:Icon})=><button key={id} onClick={()=>navigate(id)}><Icon size={17}/>{name}<ChevronRight/></button>)}
      </section> : <>
      <div className="q-columns q-grid">
        <section><button className="q-link" onClick={()=>navigate('transcription')}>Transcripción<ChevronRight/></button>
          <EngineFields settings={s} patch={patch} localModels={native?[
            ...(!catalog.some(m=>m.value===selected)?[{...model,label:model.label+' · Revisar'}]:[]),
            ...catalog,{value:'manage-models',label:'Gestionar modelos',brand:'local'}
          ]:models} manageModels={()=>navigate('transcription')}/>
          <div><Languages/>Idioma<ChoiceMenu id="quick-language" label="Idioma" value={s.language} options={[{value:'es',label:'Español'},{value:'auto',label:'Automático'},{value:'en',label:'English'},{value:'pt',label:'Português'}]} onChange={language=>patch({language})}/></div>
          <MicTest value={!native&&s.microphone==='USB (demo)'?'':s.microphone??''} change={microphone=>patch({microphone})}/>
        </section>
        <section><button className="q-link" onClick={()=>navigate('transcription',2)}>Comportamiento<ChevronRight/></button>
          {controls.map(([key,label,value])=><div key={key}><label htmlFor={'q-'+key}>{label}</label><SettingsSwitch id={'q-'+key} label={label} checked={value} onChange={v=>patch({[key]:v})}/></div>)}
        </section>
        <section className="q-keys" aria-label="Atajos"><button className="q-link" onClick={()=>navigate('hotkey')}>Atajos<ChevronRight/></button>
          <ShortcutSettings compact voice={s.hotkey} onSaved={()=>onHotkeysSaved?.()}/>
        </section>
        <FolderPicker settings={s} patch={patch} openAppearance={()=>navigate("appearance")}/>
        <HomeDictionary openDictionary={()=>navigate('dictionary')}/>
      </div></>}
      <div className="q-foot">
        {native?<button onClick={openRecorder}><Mic/>Abrir grabadora</button>:<span className="q-foot-note"><Check/>Vista previa local · Datos de ejemplo</span>}
        <HomeMetrics/>
      </div>
    </div> : <button className="q-back" onClick={()=>openTools(tools)}><ArrowLeft/>Volver</button>}
  </>
}
