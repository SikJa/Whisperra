import {useId,useRef,useState} from 'react'
import {createPortal} from 'react-dom'
import {Pipette} from 'lucide-react'
import {formatHex,hsvaToRgba,rgbaToHsva,parseHex,hslToHsv,hsvToHsl,type Hsva} from './color'
import './picker.css'

// Adaptación de Syka Code para colores opacos, sin Motion.
const formats=['HEX','RGB','HSL']
type Dropper = new()=>{open():Promise<{sRGBHex:string}>}
export default function SykaColorPicker({id,label,value,onChange,disabled}:{id?:string;label:string;value:string;disabled?:boolean;onChange:(hex:string)=>void}){
  const panel=useId()
  const trigger=useRef<HTMLButtonElement>(null)
  const [format,setFormat]=useState(0)
  const [last,setLast]=useState<Hsva>()
  const rgb=parseHex(value)??{r:0,g:0,b:0,a:1}
  const hsv=last&&formatHex(hsvaToRgba(last))===value.toLowerCase()?last:rgbaToHsva(rgb,last)
  const hsl=hsvToHsl(hsv)
  const Drop=(window as Window & {EyeDropper?:Dropper}).EyeDropper
  const update=(v:Hsva)=>{setLast(v);onChange(formatHex(hsvaToRgba(v)))}
  const channels=format===1?[rgb.r,rgb.g,rgb.b]:[hsl.h,hsl.s,hsl.l]
  function place(el:HTMLDivElement){
    const r=trigger.current!.getBoundingClientRect()
    el.style.left=Math.max(8,Math.min(innerWidth-280,r.right-272))+'px'
    el.style.top=Math.max(8,r.bottom+320>innerHeight?r.top-316:r.bottom+8)+'px'
  }
  return <>
    <button id={id} type="button" className="syka-color" ref={trigger} aria-label={label} aria-haspopup="dialog" popoverTarget={panel} disabled={disabled}>
      <i style={{background:value}}/>{value.toUpperCase()}
    </button>
    {createPortal(<div id={panel} popover="auto" role="dialog" aria-label={label} className="syka-picker"
      onBeforeToggle={e=>{if(e.newState==='open')place(e.currentTarget)}}>
      <div className="syka-area" style={{backgroundColor:'hsl('+hsv.h+' 100% 50%)'}} tabIndex={0} role="group" aria-label="Saturación y brillo, ajustá con las flechas"
        onKeyDown={e=>{
          const step=e.shiftKey?10:1
          if(!e.key.startsWith('Arrow'))return
          e.preventDefault()
          update({...hsv,s:Math.min(100,Math.max(0,hsv.s+step*(Number(e.key==='ArrowRight')-Number(e.key==='ArrowLeft')))),
            v:Math.min(100,Math.max(0,hsv.v+step*(Number(e.key==='ArrowUp')-Number(e.key==='ArrowDown'))))})
        }}
        onPointerDown={e=>{e.currentTarget.setPointerCapture(e.pointerId);move(e)}}
        onPointerMove={e=>{if(e.currentTarget.hasPointerCapture(e.pointerId))move(e)}}>
        <i style={{left:hsv.s+'%',top:100-hsv.v+'%',background:value}}/>
      </div>
      <div>{Drop&&<button type="button" aria-label="Cuentagotas" onClick={async()=>{
        try{const color=await new Drop().open();onChange(color.sRGBHex)}catch{/* cancelado */}
      }}><Pipette size={17}/></button>}
        <input type="range" min={0} max={360} aria-label="Tono" value={hsv.h} onChange={e=>update({...hsv,h:+e.target.value})}/>
      </div>
      <div>
        <button type="button" aria-label={'Formato '+formats[format]} onClick={()=>setFormat((format+1)%3)}>{formats[format]}</button>
        {format===0?<><input aria-label="Código HEX" key={value} defaultValue={value.toUpperCase()} onKeyDown={e=>{if(e.key==='Enter')e.currentTarget.blur()}}
          onBlur={e=>{const color=parseHex(e.target.value);if(color)onChange(formatHex({...color,a:1}));e.target.value=value.toUpperCase()}}/><i style={{background:value}}/></>:
          channels.map((v,i)=><input key={format+'-'+i+'-'+v} type="number" aria-label={formats[format][i]} defaultValue={Math.round(v)}
            onKeyDown={e=>{if(e.key==='Enter')e.currentTarget.blur()}}
            onBlur={e=>{
              if(!e.target.value){e.target.value=String(Math.round(v));return}
              const next=[...channels]
              next[i]=Math.min(format===1?255:i?100:360,Math.max(0,Math.round(+e.target.value)))
              e.target.value=String(next[i])
              const [a,b,c]=next
              update(format===1?rgbaToHsva({r:a,g:b,b:c,a:1},hsv):hslToHsv(a,b,c,hsv,1))
            }}/>)}
      </div>
    </div>,document.body)}
  </>
  function move(e:React.PointerEvent<HTMLDivElement>){
    const r=e.currentTarget.getBoundingClientRect()
    const pct=(n:number)=>Math.max(0,Math.min(100,n*100))
    update({...hsv,s:pct((e.clientX-r.left)/r.width),v:pct((r.bottom-e.clientY)/r.height)})
  }
}
