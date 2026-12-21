import {useLayoutEffect,useRef,useState} from 'react'
import './transitions.css'
import {createPortal} from 'react-dom'
import {Check,ChevronRight, Cpu, Cloud} from 'lucide-react'

export type Choice = {value:string;label:string;brand?:string;group?:string}
function Mark({brand}:{brand?:string}){
  if(!brand)return null
  if(brand==='local')return <Cpu/>
  if(brand==='cloud')return <Cloud/>
  return <img alt="" width={18} height={18} src={'/model-icons/'+brand+'.svg'}/>
}

// Consecutive options that share a group are wrapped in role="group" so the listbox keeps its headings accessible.
function sections(options:Choice[]){
  const out:{group?:string;items:Choice[]}[]=[]
  for(const o of options){
    const last=out[out.length-1]
    if(last&&last.group===o.group)last.items.push(o)
    else out.push({group:o.group,items:[o]})
  }
  return out
}

export default function ChoiceMenu({id,label,value,options,onChange,placeholder,disabled,onFocus}:{id:string;label:string;value:string|null;placeholder?:string;disabled?:boolean;onFocus?:()=>void;options:Choice[];onChange:(v:string)=>void}){
  const anchor=useRef<HTMLButtonElement>(null)
  const menu=useRef<HTMLDivElement>(null)
  const [open,setOpen]=useState(false)
  const [closing,setClosing]=useState(false)
  const current:Choice=options.find(o=>o.value===value)??{label:placeholder??value??'Elegir',value:value??''}
  function dismiss(){
    if(!window.matchMedia('(prefers-reduced-motion: reduce)').matches)setClosing(true)
    setOpen(false)
  }
  useLayoutEffect(()=>{
    if(!closing)return
    if(open){setClosing(false);return}
    const ms=parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--dropdown-close-dur'))||150
    const timer=setTimeout(()=>setClosing(false),ms)
    return ()=>clearTimeout(timer)
  },[closing,open])
  function close(){dismiss();anchor.current?.focus({preventScroll:true})}
  useLayoutEffect(()=>{
    if(!open)return
    const list=menu.current!, button=anchor.current!
    const position=()=>{
      const r=button.getBoundingClientRect(), w=list.offsetWidth,h=list.offsetHeight
      const right=r.right+8+w<=innerWidth-10
      const x=right?r.right+8:Math.min(innerWidth-w-10,Math.max(10,r.right-w))
      const y=right?r.top-5:r.top>h+14?r.top-h-8:r.bottom+8
      list.dataset.origin=right?'top-left':y<r.top?'bottom-right':'top-right'
      list.style.left=x+'px'
      list.style.top=Math.max(10,Math.min(innerHeight-h-10,y))+'px'
    }
    position()
    void list.offsetWidth
    list.classList.add("is-open")
    const selected=list.querySelector<HTMLButtonElement>('[aria-selected=true]')??list.querySelector('button')
    selected?.focus({preventScroll:true})
    selected?.scrollIntoView({block:'nearest'})
    const away=(e:Event)=>{if(!list.contains(e.target as Node)&&!button.contains(e.target as Node))dismiss()}
    document.addEventListener('pointerdown',away)
    document.addEventListener('focusin',away)
    window.addEventListener('resize',position)
    window.addEventListener('scroll',position,true)
    return ()=>{document.removeEventListener('pointerdown',away);document.removeEventListener('focusin',away);window.removeEventListener('resize',position);window.removeEventListener('scroll',position,true)}
  },[open])
  return <>
    <button type="button" ref={anchor} id={id} disabled={disabled||!options.length} onFocus={onFocus} data-value={value??""} data-slot="whispera-select" aria-label={label} title={current.label} aria-haspopup="listbox" aria-expanded={open} aria-controls={open?id+'-list':undefined} onClick={()=>open?dismiss():setOpen(true)} onKeyDown={e=>{if(e.key==='ArrowDown'){e.preventDefault();setOpen(true)}}}>
      <Mark brand={current.brand}/><span>{current.label}</span><ChevronRight/>
    </button>
    {(open||closing)&&createPortal(<div inert={!open} aria-hidden={!open} className={'q-options t-dropdown'+(!open?' is-closing':'')} data-quick={id.startsWith("quick-")} role="listbox" aria-label={label} id={id+'-list'} ref={menu} onKeyDown={e=>{
      if(e.key==='Escape'){e.preventDefault();close();return}
      if(e.key==='Tab'){close();return}
      const buttons=Array.from(menu.current!.querySelectorAll('button'))
      const index=buttons.indexOf(document.activeElement as HTMLButtonElement)
      const next=({ArrowDown:index+1,ArrowUp:index-1,Home:0,End:buttons.length-1} as Record<string,number>)[e.key]
      if(next!==undefined){e.preventDefault();buttons[(next+buttons.length)%buttons.length].focus()}
    }}>{sections(options).map(({group,items})=>{
      const rows=items.map(o=><div key={o.value}><button type="button" data-option-value={o.value} role="option" tabIndex={-1} aria-selected={current.value===o.value} onClick={()=>{onChange(o.value);close()}}>
      {current.value===o.value?<Check/>:<span/>}<Mark brand={o.brand}/><span className="q-option-label">{o.label}</span>
    </button></div>)
      return group?<div key={'group-'+items[0].value} role="group" aria-label={group}><div aria-hidden="true" className="q-option-group">{group}</div>{rows}</div>:rows
    })}</div>,document.body)}
  </>
}
