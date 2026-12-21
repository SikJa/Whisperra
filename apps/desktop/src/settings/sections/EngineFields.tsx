import {useState} from 'react'
import {Brain, Cpu,Cloud,HardDrive} from 'lucide-react'
import type {Settings} from '../../client'
import ChoiceMenu from '../../shared/ui/ChoiceMenu'
import {GROQ_MODELS,MAX_PROFILES,PRESETS,resolveActiveSttProfile} from '../../SttProviders'

export const models = [
  ['parakeet-v3','Parakeet v3'],['whisper-turbo','Whisper large-v3-turbo'],
  ['cohere-2-nano','Cohere Transcribe 2 Nano'],['cohere-2','Cohere Transcribe 2'],
  ['qwen3-asr-0.6b','Qwen3-ASR 0.6B'],['qwen3-asr-1.7b','Qwen3-ASR 1.7B'],
  ['nemotron-3.5-asr','Nemotron 3.5 ASR'],['granite-speech-5','Granite Speech 5.0'],
  ['parakeet-unified-en','Parakeet Unified English']
].map(([value,label])=>({value,label,brand:value.startsWith('qwen')?'qwen':value.startsWith('cohere')?'cohere':value==='whisper-turbo'?'openai':value.startsWith('granite')?'ibm':'nvidia'}))


type Props={settings:Settings;patch:(change:Partial<Settings>)=>void;detail?:boolean;localModels?:typeof models;manageModels?:()=>void}
export function EngineFields({settings:s,patch,detail=false,localModels=models,manageModels}:Props){
  const [error,setError]=useState('')
  const profiles=s.sttProfiles??[]
  const active=resolveActiveSttProfile(s)
  const local=s.transcriptionEngine==='local'
  const brand=(kind:string)=>kind==='codex'?'openai':kind==='claude'?'claude':'cloud'
  const options=[
    ...(!detail?[{value:'device',label:'Local',brand:'local'}]:[]),
    {value:'groq',label:'Groq',brand:'groq'},
    ...(['codex','claude'] as const).map(kind=>{
      const p=profiles.find(p=>p.kind===kind)
      return {value:p?.id??'new:'+kind,label:kind==='codex'?'Codex':'Claude',brand:brand(kind)}
    }),
  ]
  for(const p of profiles)if(!options.some(o=>o.value===p.id))options.push({value:p.id,label:p.name,brand:brand(p.kind)})
  function select(value:string){
    setError('')
    if(value==='device'){patch({transcriptionEngine:'local'});return}
    const preset=PRESETS.find(p=>'new:'+p.key===value)
    if(preset){
      if(profiles.length>=MAX_PROFILES){setError('Alcanzaste el límite de perfiles.');return}
      const created=preset.build(preset.key+'-'+Date.now())
      patch({transcriptionEngine:'groq',activeSttProfile:created.id,sttProfiles:[...profiles,created]})
    }else patch({transcriptionEngine:'groq',activeSttProfile:value})
  }
  const key=detail?'detail':'quick'
  return <>
    {(!detail||!local)&&<div><Cpu/>{detail?'Proveedor':'Motor'}<ChoiceMenu id={key+'-engine'} label={detail?'Proveedor':'Motor'} value={local?'device':active.id} options={options} onChange={select}/></div>}
    <div><Brain/>Modelo
      {local?<ChoiceMenu id={key+'-model'} label="Modelo" options={localModels} value={s.localModel||models[0].value} onChange={localModel=>localModel==='manage-models'?manageModels?.():patch({localModel})}/>
        :active.id==='groq'?<ChoiceMenu id={key+'-model'} label="Modelo" options={GROQ_MODELS.map(m=>({...m,brand:'openai'}))} value={s.model} onChange={model=>patch({model})}/>
        :<span className="q-model-fixed">{active.model}</span>}
    </div>
    {detail&&<p className="q-engine-note">{local?<><HardDrive/>El modelo se instala y se ejecuta en tu equipo desde la app de escritorio.</>:<><Cloud/>{active.kind==='codex'?'Usa tu sesión de ChatGPT en Codex.':active.kind==='claude'?'Usa tu suscripción de Claude Code.':'La cuenta y sus credenciales se configuran en la aplicación de escritorio.'}</>}</p>}
    {error&&<p role="alert">{error}</p>}
  </>
}
