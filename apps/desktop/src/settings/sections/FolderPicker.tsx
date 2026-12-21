import {ChevronLeft,ChevronRight} from 'lucide-react'
import {contrastInk} from '../../palette'
import {useId,type CSSProperties,type ReactNode} from 'react'
import IndicatorArtwork from '../../IndicatorArtwork'
import {artworkModel,artworkOf,artworkPatch,pickerArtworks,type ArtworkId} from '../../artwork-models'
import type {Settings} from '../../client'
import SykaColorPicker from '../../shared/ui/SykaColorPicker'
import LiveFolderPreview from './LiveFolderPreview'
import PillPreview from '../../PillPreview'
import {LIVE_TEXT_ENGINES,liveTextSupport} from '../../pill-live'
import {PILL_ACCENTS,PILL_RED} from '../../dictation-pill-gl'

interface Props {
  settings:Settings
  patch:(change:Partial<Settings>)=>void
  openAppearance?:()=>void
  /** Apariencia page: animated preview that follows scale, placement and pattern. */
  live?:boolean
}

/** Recorder scale the pill is drawn 1:1 at (see DictationPill). */
const PILL_BASE_SCALE=.85
/** Apariencia stage: the pill at the recorder size, enlarged so its detail reads. */
const PILL_STAGE_ZOOM=1.3
/** Widest pill that fits the Apariencia stage, in screen pixels. */
const PILL_STAGE_WIDTH=560
/** Inicio card: a larger pill, kept inside the card. */
const PILL_CARD_ZOOM=1.6
const PILL_CARD_WIDTH=160

const NAMES:Partial<Record<ArtworkId,string>>={original:'Carpeta animada',metallic:'Carpeta metálica',pill:'Píldora en vivo'}

export default function FolderPicker({settings,patch,openAppearance,live}:Props){
  const current=artworkOf(settings)
  const index=Math.max(0,pickerArtworks.indexOf(current))
  const id=pickerArtworks[index]
  const metal=id==='metallic'
  const pill=id==='pill'
  const model=artworkModel(id)
  const step=(by:number)=>patch(artworkPatch(pickerArtworks[(index+by+pickerArtworks.length)%pickerArtworks.length]))
  const name=NAMES[id]??model.name
  const support=pill?liveTextSupport(settings):undefined
  const accent=pill?model.color(settings):''
  const picker=<SykaColorPicker id="folder-color" label={pill?'Color de la píldora':'Color de la carpeta'} value={model.color(settings)} onChange={hex=>patch(model.patchColor(settings,hex))}/>
  const color=pill?<PillAccents value={accent} onChange={hex=>patch(model.patchColor(settings,hex))}>{picker}</PillAccents>:picker
  const stageZoom=PILL_STAGE_ZOOM*Math.max(.6,Math.min(1.25,settings.recorderScale||PILL_BASE_SCALE))/PILL_BASE_SCALE
  if(live)return <section className="q-folder q-folder-live" aria-label="Apariencia del indicador de dictado">
    <div className="q-folder-live-stage" role="group" aria-label="Modelo de indicador">
      {pill?<div className="lp-stage pill-stage" aria-hidden="true"><PillPreview live={support!.live} accent={accent} zoom={stageZoom} maxWidth={PILL_STAGE_WIDTH/stageZoom}/></div>:
        <LiveFolderPreview settings={settings} metal={metal} color={model.color(settings)}/>}
      <button className="q-stage-arrow" data-side="prev" aria-label="Modelo anterior" onClick={()=>step(-1)}><ChevronLeft/></button>
      <button className="q-stage-arrow" data-side="next" aria-label="Modelo siguiente" onClick={()=>step(1)}><ChevronRight/></button>
    </div>
    <div className="q-folder-live-bar">
      <strong aria-live="polite">{name}</strong>
      {color}
    </div>
    {support&&<div className="pill-live-note" role="note">
      <p data-live={support.live}>{support.current}</p>
      <p>{LIVE_TEXT_ENGINES}</p>
    </div>}
  </section>
  return <section className="q-folder" aria-label="Apariencia del indicador de dictado">
    {openAppearance&&<button className="q-link" onClick={openAppearance}>Apariencia<ChevronRight/></button>}
    <div className="q-folder-controls">
      <div className="q-carousel" role="group" aria-label="Modelo de indicador">
        <button aria-label="Modelo anterior" onClick={()=>step(-1)}><ChevronLeft/></button>
        <div className="q-folder-stage" data-artwork={id} aria-hidden="true">
          {pill?<PillPreview live={support!.live} accent={accent} zoom={PILL_CARD_ZOOM} maxWidth={PILL_CARD_WIDTH}/>:metal?<IndicatorArtwork kind="folder" original={settings.metallicOriginal??true} color={model.color(settings)}/>:
            <FolderThumbnail color={settings.color}/>}
        </div>
        <button aria-label="Modelo siguiente" onClick={()=>step(1)}><ChevronRight/></button>
      </div>
      <div className="q-folder-detail">
        <strong aria-live="polite">{name}</strong>
        {color}
        {support&&<p className="pill-live-hint" data-live={support.live} title={LIVE_TEXT_ENGINES}>{support.live?'Texto en vivo con tu motor':'Sin texto en vivo con tu motor'}</p>}
      </div>
    </div>
  </section>
}

/** Preset accents for the pill, then the free picker. */
function PillAccents({value,onChange,children}:{value:string;onChange:(hex:string)=>void;children:ReactNode}){
  const current=value.toUpperCase()
  const presetHex=(hex:string)=>hex||PILL_RED
  return <div className="pill-accents" role="radiogroup" aria-label="Color de la píldora">
    {PILL_ACCENTS.map(tone=><button key={tone.id} type="button" role="radio" className="pill-accent" data-tone={tone.id}
      aria-checked={presetHex(tone.hex)===current} aria-label={tone.name} title={tone.name}
      style={{'--swatch':presetHex(tone.hex)} as CSSProperties} onClick={()=>onChange(presetHex(tone.hex))}/>)}
    {children}
  </div>
}

// Rest pose only. The recorder keeps its own animation and physics.
function FolderThumbnail({color}:{color:string}){
  const paper=useId()
  const dark=contrastInk(color)==='#171717'
  return <svg viewBox="0 0 321 270" width="321" height="270" aria-hidden="true">
    <defs>
      <g id={paper}>
        <rect width="164" height="214" rx="20" fill={dark?'#262626':'#f1f1f1'} stroke={dark?'#404040':'#e0e0e0'}/>
        <path d="M22 32h76" strokeWidth="13" strokeLinecap="round" stroke={dark?'#737373':'#d4d4d4'}/>
        <path d="M15 64h134 M15 78h134 M15 92h134 M15 106h134 M15 120h134 M15 134h134 M15 148h134 M15 162h134 M15 176h134 M15 190h134" stroke={dark?'#737373':'#d4d4d4'} strokeDasharray="64 6" strokeWidth="6" strokeLinecap="round"/>
      </g>
    </defs>
    <rect x="1" y="1" width="319" height="268" rx="25" fill={color} stroke="white" strokeOpacity=".28" strokeWidth="3"/>
    <use href={'#'+paper} transform="translate(200 125) rotate(10) translate(-82 -107)"/>
    <use href={'#'+paper} transform="translate(163 115) rotate(2) translate(-82 -107)"/>
    <use href={'#'+paper} transform="translate(120 113) rotate(-5) translate(-82 -107)"/>
    <path transform="translate(-5 23) scale(1.03 1.02)" d="M0 25C0 11.1929 11.1929 0 25 0H136.084C143.044 0 149.689 2.90139 154.42 8.00608L178.08 33.5343C182.811 38.639 189.456 41.5404 196.416 41.5404H296C309.807 41.5404 321 52.7333 321 66.5404V216C321 229.807 309.807 241 296 241H25C11.1929 241 0 229.807 0 216V25Z" fill={color} fillOpacity=".45" stroke="white" strokeOpacity=".4"/>
  </svg>
}
