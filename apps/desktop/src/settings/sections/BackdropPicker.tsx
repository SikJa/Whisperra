import {useRef,useState,type CSSProperties} from 'react'
import {invoke,convertFileSrc} from '@tauri-apps/api/core'
import {ImagePlus,Monitor,Image as ImageIcon,Palette,X} from 'lucide-react'
import {native,type Settings} from '../../client'
import {BUNDLED_WALLPAPER} from '../../app-theme-data'
import SykaColorPicker from '../../shared/ui/SykaColorPicker'
import defaultWallpaper from '../../assets/wallpaper-default.webp'
import {systemName} from '../../platform'
import './backdrop.css'

type Mode='desktop'|'image'|'color'
const SWATCHES=['#0b0b0d','#18181b','#1c1917','#0f172a','#14201a','#2a1215']
const DEFAULT_DIM=74

export function backdropMode(settings:Settings):Mode{
  if(settings.appBackgroundImage)return 'image'
  if(settings.appBackground)return 'color'
  return 'desktop'
}
export function backdropImageUrl(image?:string){
  if(!image)return undefined
  if(image===BUNDLED_WALLPAPER)return defaultWallpaper
  return native&&!/^(data:|blob:|https?:)/.test(image)?convertFileSrc(image,'whispera-wallpaper'):image
}

// Layer painted behind the whole Settings window. Without image or color the
// window stays transparent and the native Mica material shows through.
export function SettingsBackdrop({settings}:{settings:Settings}){
  const mode=backdropMode(settings)
  if(mode==='desktop')return null
  const dim=(settings.appBackgroundDim??DEFAULT_DIM)/100
  return <div className="settings-backdrop" data-mode={mode} aria-hidden="true"
    style={{'--backdrop-color':settings.appBackground||'#18181b','--backdrop-dim':dim} as CSSProperties}>
    {mode==='image'&&<img src={backdropImageUrl(settings.appBackgroundImage)} alt="" draggable={false}/>}
  </div>
}

async function scaledImage(file:File){
  if(file.size>25*1024*1024)throw Error('Elegí una imagen de hasta 25 MB.')
  const bitmap=await createImageBitmap(file)
  try{
    const factor=Math.min(1,1920/bitmap.width,1200/bitmap.height)
    const canvas=document.createElement('canvas')
    canvas.width=Math.max(1,Math.round(bitmap.width*factor))
    canvas.height=Math.max(1,Math.round(bitmap.height*factor))
    const context=canvas.getContext('2d',{alpha:false})
    if(!context)throw Error('No se pudo preparar la imagen.')
    context.drawImage(bitmap,0,0,canvas.width,canvas.height)
    return await new Promise<Blob>((resolve,reject)=>canvas.toBlob(
      blob=>blob?resolve(blob):reject(Error('No se pudo guardar la imagen.')),native?'image/png':'image/webp',.85))
  }finally{bitmap.close()}
}

export default function BackdropPicker({settings,patch}:{settings:Settings;patch:(change:Partial<Settings>)=>void}){
  const mode=backdropMode(settings)
  const input=useRef<HTMLInputElement>(null)
  const [busy,setBusy]=useState(false)
  const [error,setError]=useState('')
  const image=settings.appBackgroundImage
  const custom=image&&image!==BUNDLED_WALLPAPER?image:''
  const [lastCustom,setLastCustom]=useState(custom)
  const color=settings.appBackground||'#18181b'
  const dim=settings.appBackgroundDim??DEFAULT_DIM

  const choose=(next:Mode)=>{
    setError('')
    if(next==='desktop')patch({appBackgroundImage:'',appBackground:''})
    else if(next==='image')patch({appBackgroundImage:custom||lastCustom||BUNDLED_WALLPAPER,appBackground:''})
    else patch({appBackgroundImage:'',appBackground:color})
  }
  async function upload(file:File){
    setError('');setBusy(true)
    try{
      const blob=await scaledImage(file)
      const stored=native?await invoke<string>('settings_wallpaper_store',await blob.arrayBuffer()):await new Promise<string>((resolve,reject)=>{
        const reader=new FileReader()
        reader.onload=()=>resolve(String(reader.result));reader.onerror=()=>reject(reader.error)
        reader.readAsDataURL(blob)
      })
      setLastCustom(stored)
      patch({appBackgroundImage:stored,appBackground:''})
    }catch(cause){setError(cause instanceof Error?cause.message:String(cause))}
    finally{setBusy(false)}
  }

  const modes:[Mode,string,typeof Monitor][]=[['desktop','Escritorio',Monitor],['image','Imagen',ImageIcon],['color','Color',Palette]]
  return <section className="bd-picker" aria-label="Fondo de la ventana">
    <div className="bd-head">
      <div><h3>Fondo de la ventana</h3>
        <p>{mode==='desktop'?`Transparente: ${systemName} tiñe la ventana con los colores de tu fondo de escritorio.`:mode==='image'?'Una imagen detrás de todos los paneles. Los paneles son translúcidos y toman su color.':'Un color sólido detrás de los paneles translúcidos.'}</p>
      </div>
      <div className="bd-modes" role="radiogroup" aria-label="Tipo de fondo">
        {modes.map(([value,label,Icon])=><button key={value} type="button" role="radio" aria-checked={mode===value} onClick={()=>choose(value)}><Icon/>{label}</button>)}
      </div>
    </div>

    {mode==='image'&&<div className="bd-body">
      <div className="bd-thumbs" role="radiogroup" aria-label="Imagen de fondo">
        <button type="button" role="radio" aria-checked={image===BUNDLED_WALLPAPER} aria-label="Imagen predeterminada" onClick={()=>patch({appBackgroundImage:BUNDLED_WALLPAPER})}><img src={defaultWallpaper} alt=""/></button>
        {(custom||lastCustom)&&<button type="button" role="radio" aria-checked={!!custom} aria-label="Tu imagen" onClick={()=>patch({appBackgroundImage:custom||lastCustom})}><img src={backdropImageUrl(custom||lastCustom)} alt=""/></button>}
        <button type="button" className="bd-upload" disabled={busy} onClick={()=>input.current?.click()}><ImagePlus/>{busy?'Preparando…':'Elegir imagen'}</button>
        <input ref={input} type="file" accept="image/png,image/jpeg,image/webp,image/bmp" hidden onChange={event=>{const file=event.currentTarget.files?.[0];event.currentTarget.value='';if(file)void upload(file)}}/>
      </div>
      <div className="bd-dim">
        <label htmlFor="bd-dim">Oscurecer <span>{dim}%</span></label>
        <div className="size-control"><input id="bd-dim" type="range" min={40} max={92} value={dim} aria-valuetext={`${dim} %`}
          style={{'--range-progress':`${(dim-40)/52*100}%`} as CSSProperties}
          onChange={event=>patch({appBackgroundDim:Number(event.target.value)})}/></div>
      </div>
    </div>}

    {mode==='color'&&<div className="bd-body bd-colors">
      <div className="q-colors" role="radiogroup" aria-label="Color de fondo">
        {SWATCHES.map(hex=><button key={hex} type="button" role="radio" aria-checked={color.toLowerCase()===hex} aria-label={hex} style={{backgroundColor:hex}} onClick={()=>patch({appBackground:hex})}/>)}
      </div>
      <SykaColorPicker id="bd-color" label="Otro color" value={color} onChange={appBackground=>patch({appBackground})}/>
    </div>}

    {error&&<p className="bd-error" role="alert"><X/>{error}</p>}
  </section>
}
