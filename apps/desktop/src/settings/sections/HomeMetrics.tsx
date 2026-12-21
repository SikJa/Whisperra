import {useEffect,useId,useState,type ReactNode} from 'react'
import {Cpu,Gpu,HardDrive,MemoryStick} from 'lucide-react'
import * as api from '../../client'

// Live, real readings only: anything the backend does not report is simply not shown.
// gpuPercent / gpuMemoryMb are optional until the backend reports them.
type Stats=api.MemoryStats&{gpuPercent?:number;gpuMemoryMb?:number}
const POLL_MS=3000

const mb=(value:number)=>value>=1024?`${(value/1024).toFixed(1).replace('.',',')} GB`:`${Math.round(value)} MB`
const bytes=(value:number)=>mb(value/1048576)
const pct=(value:number)=>`${value<10?value.toFixed(1).replace('.',','):Math.round(value)} %`
const finite=(value:unknown):value is number=>typeof value==='number'&&Number.isFinite(value)
// Adapter names are long ("NVIDIA GeForce RTX 3060 Laptop GPU"): keep the model.
const shortGpu=(label:string)=>label.replace(/\((R|TM)\)/gi,'').replace(/\b(NVIDIA|AMD|Intel|GeForce|Radeon|Graphics|Laptop|GPU)\b/gi,'').replace(/\s+/g,' ').trim()||label

/** One reading with its own styled tooltip (no native title bubble). */
function Metric({icon,label,value,sub,tip,warn}:{icon:ReactNode;label:string;value:string;sub?:string;tip:string;warn?:boolean}){
  const id=useId()
  return <li tabIndex={0} aria-describedby={id} data-warn={warn||undefined}>
    {icon}<span className="q-metric-label">{label}</span><span className="q-metric-value">{value}</span>
    {sub&&<span className="q-metric-sub">{sub}</span>}
    <span role="tooltip" id={id} className="q-metric-tip">{tip}</span>
  </li>
}

export default function HomeMetrics(){
  const [stats,setStats]=useState<Stats|null>(null)
  const [disk,setDisk]=useState<number>()
  useEffect(()=>{
    if(!api.native)return
    let alive=true
    let timer:number|undefined
    const read=()=>void api.memoryStats().then(next=>{if(alive)setStats(next as Stats|null)}).catch(()=>{})
    // Poll only while this window is visible; a hidden window costs zero calls.
    const sync=()=>{
      window.clearInterval(timer);timer=undefined
      if(document.visibilityState!=='visible')return
      read()
      timer=window.setInterval(read,POLL_MS)
    }
    sync()
    void api.storageUsage().then(usage=>{if(alive&&usage)setDisk(usage.totalBytes)}).catch(()=>{})
    document.addEventListener('visibilitychange',sync)
    return ()=>{alive=false;window.clearInterval(timer);document.removeEventListener('visibilitychange',sync)}
  },[])
  if(!api.native||!stats)return null
  const usedSystem=stats.systemTotalMb>0?Math.round((1-stats.systemAvailableMb/stats.systemTotalMb)*100):undefined
  const gpuName=stats.gpuLabel?shortGpu(stats.gpuLabel):undefined
  const gpuValue=finite(stats.gpuPercent)?pct(stats.gpuPercent):finite(stats.gpuMemoryMb)?mb(stats.gpuMemoryMb):gpuName
  const gpuTip=[
    stats.gpuLabel&&`Placa de video: ${stats.gpuLabel}.`,
    finite(stats.gpuPercent)&&`Whispera la está usando al ${pct(stats.gpuPercent)}.`,
    finite(stats.gpuMemoryMb)&&`Memoria de video de Whispera: ${mb(stats.gpuMemoryMb)}.`,
  ].filter(Boolean).join(' ')
  return <ul className="q-metrics" aria-label="Recursos que usa Whispera">
    <Metric icon={<MemoryStick aria-hidden="true"/>} label="RAM" value={mb(stats.privateMb)} sub="en uso" warn={stats.lowMemory}
      tip={`Whispera ocupa ${mb(stats.privateMb)} de memoria RAM.${stats.systemTotalMb>0?` A tu equipo le quedan ${mb(stats.systemAvailableMb)} libres de ${mb(stats.systemTotalMb)}${usedSystem!==undefined?` (${usedSystem} % en uso)`:''}.`:''}`}/>
    {finite(stats.cpuPercent)&&<Metric icon={<Cpu aria-hidden="true"/>} label="CPU" value={pct(stats.cpuPercent)}
      tip={`Whispera está usando el ${pct(stats.cpuPercent)} del procesador.`}/>}
    {gpuValue&&<Metric icon={<Gpu aria-hidden="true"/>} label="GPU" value={gpuValue}
      sub={gpuValue!==gpuName?gpuName:undefined} tip={gpuTip||'Placa de video que usa Whispera.'}/>}
    {disk!==undefined&&<Metric icon={<HardDrive aria-hidden="true"/>} label="Datos" value={bytes(disk)}
      tip={`Lo que ocupan en el disco tus grabaciones, capturas, historial y modelos de Whispera: ${bytes(disk)}.`}/>}
  </ul>
}
