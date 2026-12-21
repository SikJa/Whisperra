import {useEffect,useState,type FormEvent} from 'react'
import {ArrowRight,ChevronRight,Plus,X} from 'lucide-react'
import * as api from '../../client'

// Home's dictionary block: quick add plus the active rules, scrolling inside its own box.
export default function HomeDictionary({openDictionary}:{openDictionary:()=>void}){
  const [rules,setRules]=useState<api.Rule[]>()
  const [source,setSource]=useState('')
  const [target,setTarget]=useState('')
  const [busy,setBusy]=useState(false)
  const [error,setError]=useState('')
  useEffect(()=>{
    let alive=true
    const load=()=>void api.readRules().then(list=>{if(alive)setRules(list)}).catch(e=>{if(alive){setRules([]);setError(String(e))}})
    load()
    window.addEventListener('focus',load)
    return ()=>{alive=false;window.removeEventListener('focus',load)}
  },[])
  async function commit(next:api.Rule[]){
    if(!rules)return
    setBusy(true);setError('')
    try{await api.saveRules(next,rules);setRules(next);return true}
    catch(e){setError(String(e));setRules(await api.readRules().catch(()=>rules));return false}
    finally{setBusy(false)}
  }
  async function add(event:FormEvent){
    event.preventDefault()
    const from=source.trim(),to=target.trim()
    if(!from||!to||busy||!rules)return
    if(await commit([...rules,{id:crypto.randomUUID(),source:from,target:to,enabled:true}])){setSource('');setTarget('')}
  }
  const active=(rules??[]).filter(rule=>rule.enabled)
  return <section className="q-dict" aria-label="Diccionario personal">
    <button className="q-link" onClick={openDictionary}>Diccionario personal<ChevronRight/></button>
    <form className="q-dict-add" onSubmit={e=>void add(e)}>
      <input aria-label="Palabra detectada" placeholder="Palabra" value={source} onChange={e=>setSource(e.target.value)} maxLength={120}/>
      <ArrowRight className="q-dict-arrow" aria-hidden="true"/>
      <input aria-label="Corrección" placeholder="Corrección" value={target} onChange={e=>setTarget(e.target.value)} maxLength={120}/>
      <button type="submit" aria-label="Agregar corrección" disabled={busy||!source.trim()||!target.trim()||!rules}><Plus/></button>
    </form>
    <ul className="q-dict-list" aria-label="Reglas activas" aria-busy={rules===undefined}>
      {active.map(rule=><li key={rule.id}>
        <span title={rule.source}>{rule.source}</span>
        <ArrowRight className="q-dict-arrow" aria-hidden="true"/>
        <strong title={rule.target}>{rule.target}</strong>
        <button type="button" aria-label={`Eliminar ${rule.source}`} disabled={busy} onClick={()=>void commit((rules??[]).filter(r=>r.id!==rule.id))}><X/></button>
      </li>)}
      {rules&&!active.length&&<li className="q-dict-empty">Sin reglas activas. Agregá nombres o términos que el dictado confunde.</li>}
    </ul>
    {error&&<p className="q-dict-error" role="alert">{error}</p>}
  </section>
}
