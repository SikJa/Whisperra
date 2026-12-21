import {useEffect,useId,useState,type CSSProperties} from 'react'
import {Pause,Square,Volume2} from 'lucide-react'
import {contrastInk} from '../../palette'
import IndicatorArtwork from '../../IndicatorArtwork'
import type {Settings} from '../../client'
import './live-preview.css'

// Lightweight stand-in for the floating recorder: same paper cycles and the same
// control placements, drawn with SVG + CSS transforms (no WebGL, no goo filter).
const STAIRS=[[1,0,0],[1,1,0],[1,1,1],[0,1,1],[0,0,1],[0,0,0]]
const WAVE=[0,1,2,1]
const STEP_MS=650

function usePaperStep(enabled:boolean){
  const [step,setStep]=useState(0)
  useEffect(()=>{
    if(!enabled)return
    const reduce=window.matchMedia('(prefers-reduced-motion: reduce)')
    let id:number|undefined
    const sync=()=>{
      window.clearInterval(id);id=undefined
      if(!reduce.matches&&document.visibilityState==='visible')id=window.setInterval(()=>setStep(s=>s+1),STEP_MS)
    }
    sync()
    reduce.addEventListener('change',sync)
    document.addEventListener('visibilitychange',sync)
    return ()=>{window.clearInterval(id);reduce.removeEventListener('change',sync);document.removeEventListener('visibilitychange',sync)}
  },[enabled])
  return step
}

function raised(pattern:Settings['pattern'],step:number){
  if(pattern==='stairs')return STAIRS[step%STAIRS.length].map(Boolean)
  const active=WAVE[step%WAVE.length]
  return [0,1,2].map(i=>i===active)
}

export default function LiveFolderPreview({settings,metal,color}:{settings:Settings;metal:boolean;color:string}){
  const paper=useId()
  const step=usePaperStep(!metal)
  const papers=raised(settings.pattern,step)
  const dark=contrastInk(color)==='#171717'
  const placement=settings.placement??'right'
  const scale=Math.max(.6,Math.min(1.25,settings.recorderScale||1))
  const controls=[{name:'Sonido',icon:<Volume2/>},{name:'Pausa',icon:<Pause fill="currentColor" strokeWidth={1.5}/>},{name:'Detener',icon:<Square fill="currentColor" strokeWidth={1.5}/>}]
  return <div className="lp-stage" aria-hidden="true">
    <div className="lp-rig" data-placement={placement} style={{'--lp-scale':scale,'--lp-ink':contrastInk(color),'--lp-fill':color} as CSSProperties}>
      <div className="lp-folder" data-artwork={metal?'metallic':'original'}>
        {metal?<IndicatorArtwork kind="folder" original={settings.metallicOriginal??true} color={color}/>:
        <svg viewBox="0 -80 321 430" width="321" height="430">
          <defs>
            <g id={paper}>
              <rect width="164" height="214" rx="20" fill={dark?'#262626':'#f1f1f1'} stroke={dark?'#404040':'#e0e0e0'}/>
              <path d="M22 32h76" strokeWidth="13" strokeLinecap="round" stroke={dark?'#737373':'#d4d4d4'}/>
              <path d="M15 64h134 M15 78h134 M15 92h134 M15 106h134 M15 120h134 M15 134h134 M15 148h134 M15 162h134 M15 176h134 M15 190h134" stroke={dark?'#737373':'#d4d4d4'} strokeDasharray="64 6" strokeWidth="6" strokeLinecap="round"/>
            </g>
          </defs>
          <rect x="1" y="1" width="319" height="268" rx="25" fill={color} stroke="white" strokeOpacity=".28" strokeWidth="3"/>
          {[
            'translate(120 113) rotate(-5) translate(-82 -107)',
            'translate(163 115) rotate(2) translate(-82 -107)',
            'translate(200 125) rotate(10) translate(-82 -107)'
          ].map((transform,index)=><g key={index} className="lp-paper" data-up={papers[index]} style={{'--lp-i':index} as CSSProperties}>
            <use href={'#'+paper} transform={transform}/>
          </g>)}
          <path transform="translate(-5 23) scale(1.03 1.02)" d="M0 25C0 11.1929 11.1929 0 25 0H136.084C143.044 0 149.689 2.90139 154.42 8.00608L178.08 33.5343C182.811 38.639 189.456 41.5404 196.416 41.5404H296C309.807 41.5404 321 52.7333 321 66.5404V216C321 229.807 309.807 241 296 241H25C11.1929 241 0 229.807 0 216V25Z" fill={color} fillOpacity=".45" stroke="white" strokeOpacity=".4"/>
        </svg>}
      </div>
      {controls.map((control,index)=><span key={control.name} className="lp-control" style={{'--lp-i':index} as CSSProperties} title={control.name}>{control.icon}</span>)}
    </div>
  </div>
}
