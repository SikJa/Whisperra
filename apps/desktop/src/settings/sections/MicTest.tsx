import {useEffect,useRef,useState} from 'react'
import {Mic,AudioLines,Square} from 'lucide-react'
import {invoke} from '@tauri-apps/api/core'
import {native} from '../../client'
import ChoiceMenu from '../../shared/ui/ChoiceMenu'

export default function MicTest({value,change}:{value:string;change:(name:string)=>void}){
  const [names,setNames]=useState<string[]>([])
  const [devices,setDevices]=useState<MediaDeviceInfo[]>([])
  const [active,setActive]=useState(false)
  const [error,setError]=useState('')
  const bar=useRef<HTMLMeterElement>(null)
  useEffect(()=>{
    const media=navigator.mediaDevices
    let live=true
    async function load(){
      if(native){
        try{
          const list=await invoke<string[]>('audio_input_devices')
          if(live)setNames(list)
        }catch{if(live)setError('No se pudo consultar el micrófono.')}
        return
      }
      try{
        const inputs=(await media.enumerateDevices()).filter(d=>d.kind==='audioinput'&&d.deviceId&&d.deviceId!=='default'&&d.label)
        if(live)setDevices(inputs)
      }catch{if(live)setError('No se pudo consultar el micrófono.')}
    }
    void load()
    media?.addEventListener('devicechange',load)
    return ()=>{live=false;media?.removeEventListener('devicechange',load)}
  },[])
  useEffect(()=>{
    if(!active)return
    let live=true,stream:MediaStream|undefined,ctx:AudioContext|undefined,timer:number|undefined
    const stop=()=>setActive(false)
    const hidden=()=>{if(document.hidden)stop()}
    document.addEventListener('visibilitychange',hidden)
    async function start(){
      try{
        // Native settings store device names. Browser IDs are temporary and only
        // available after the user grants microphone access.
        let inputs=devices
        if(native&&value){
          inputs=(await navigator.mediaDevices.enumerateDevices()).filter(d=>d.kind==='audioinput')
          if(!live)return
          if(!inputs.some(d=>d.label)){
            const permission=await navigator.mediaDevices.getUserMedia({audio:true})
            permission.getTracks().forEach(t=>t.stop())
            if(!live)return
            inputs=(await navigator.mediaDevices.enumerateDevices()).filter(d=>d.kind==='audioinput')
            if(!live)return
          }
        }
        const id=inputs.find(d=>d.label===value)?.deviceId
        if(value&&!id)throw Error('missing')
        ctx=new AudioContext()
        await ctx.resume()
        if(!live)return
        stream=await navigator.mediaDevices.getUserMedia({audio:id?{deviceId:{exact:id}}:true})
        if(!live){stream.getTracks().forEach(t=>t.stop());return}
        stream.getTracks().forEach(t=>t.onended=stop)
        const analyzer=ctx.createAnalyser()
        analyzer.fftSize=512
        ctx.createMediaStreamSource(stream).connect(analyzer)
        const buffer=new Float32Array(512)
        const available=await navigator.mediaDevices.enumerateDevices()
        if(!live)return
        setDevices(available.filter(d=>d.kind==='audioinput'&&d.deviceId!=='default'&&d.label))
        timer=window.setInterval(()=>{
          analyzer.getFloatTimeDomainData(buffer)
          let sum=0
          for(const n of buffer)sum+=n*n
          if(bar.current)bar.current.value=Math.min(1,5*Math.sqrt(sum/buffer.length))
        },80)
      }catch(e){if(live){setError(e instanceof Error&&e.message==='missing'?'Elegí un micrófono disponible.':'Revisá el permiso de micrófono y el dispositivo.');stop()}}
    }
    void start()
    return ()=>{live=false;document.removeEventListener('visibilitychange',hidden);clearInterval(timer);stream?.getTracks().forEach(t=>t.stop());void ctx?.close();if(bar.current)bar.current.value=0}
  },[active,value])
  const labels=[...new Set(native?names:devices.map(d=>d.label))]
  return <>
    <div><Mic/>Micrófono<ChoiceMenu id="quick-mic" label="Micrófono" value={value}
      options={[{value:'',label:'Predeterminado'},...(value&&!labels.includes(value)?[{value,label:value+' (sin verificar)'}]:[]),...labels.map(label=>({value:label,label}))]}
      onChange={name=>{setError('');setActive(false);change(name)}}/></div>
    <div className="q-level"><meter min={0} max={1} ref={bar} aria-label="Nivel de entrada"/>
      <button aria-pressed={active} onClick={()=>{setError('');setActive(!active)}}>{active?<Square/>:<AudioLines/>}{active?'Detener':'Probar micrófono'}</button></div>
    {error&&<small role="alert">{error}</small>}
  </>
}
