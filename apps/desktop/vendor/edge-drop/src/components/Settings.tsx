import { useEffect, useState } from 'react'
import { useStore } from '../store/appStore'
import { HotkeyRecorder } from './HotkeyRecorder'
import type { DisplayInfo, Settings as Preferences } from '../../shared/types'

type Choice = readonly [string | number, string]
export function Settings({isHorizontal}: {inlineIndicatorStyle?: boolean; isHorizontal?: boolean}) {
  const prefs = useStore(s => s.settings)
  const edgeBusy = useStore(s => Boolean(s.edgeTransition?.active))
  const [displays, setDisplays] = useState<DisplayInfo[]>([])
  const [error, setError] = useState('')
  useEffect(() => { void window.edge.getDisplays().then(setDisplays).catch(() => setDisplays([])) }, [])
  async function save(change: Partial<Preferences>) {
    setError('')
    try {
      if (change.stickPosition) await useStore.getState().startEdgeTransition(change.stickPosition)
      else await useStore.getState().patchSettings(change)
    } catch (e) { setError(String(e)) }
  }
  function toggle(key: 'incognito'|'clearUnpinnedOnRestart', label: string) {
    return <button className="wr-toggle" role="switch" aria-checked={!!prefs[key]} onClick={() => void save({[key]: !prefs[key]})}>{label}<i/></button>
  }
  function choices(key: keyof Preferences,label: string,options: Choice[],value = prefs[key]) {
    const disabled = key === 'stickPosition' && edgeBusy
    return <div role="group" aria-label={label}><span>{label}</span><div className="wr-options">
      {options.map(([v,name]) => <button key={v} aria-pressed={value === v} disabled={disabled} onClick={() => void save({ [key]:v })}>{name}</button>)}
    </div></div>
  }
  const count = prefs.historyLimit
  const hours = prefs.autoDeleteHours
  return <section className={'wr-settings'+(isHorizontal?' wr-top':'')}>
    {error && <div role="alert">{error}</div>}
    <div><span>Atajo global</span><HotkeyRecorder hotkey={prefs.toggleHotkey || 'Alt+C'} onChange={toggleHotkey=>void save({toggleHotkey})}/></div>
    {toggle('incognito','Modo incógnito')}
    {toggle('clearUnpinnedOnRestart','Borrar no fijados al reiniciar')}
    {choices('historyLimit','Capacidad del historial',[...new Set([100,250,500,1000,count])].sort((a,b)=>a-b).map(n=>[n,String(n)]))}
    {choices('autoDeleteHours','Eliminar automáticamente',[...new Set([0,1,6,24,168,hours])].sort((a,b)=>a-b).map(n=>[n,!n?'Nunca':n%24?n+' h':n/24+' d']))}
    {choices('stickPosition','Posición',[['left','Izquierda'],['top','Arriba'],['right','Derecha']])}
    {choices(isHorizontal?'horizontalOffset':'verticalOffset','Alineación',[[0,isHorizontal?'Izquierda':'Arriba'],[0.5,'Centro'],[1,isHorizontal?'Derecha':'Abajo']])}
    {displays.length>1 ? choices('stickDisplayId','Pantalla',displays.map(d=>[d.id,d.label || String(d.id)]),prefs.stickDisplayId ?? displays.find(d=>d.isPrimary)?.id) : <div>Pantalla principal</div>}
    {choices('hotZoneHeight','Longitud de desplazamiento',[[.25,'Corta'],[.4,'Media'],[.6,'Larga']])}
    {!isHorizontal && choices('panelHeight','Altura del panel',[[.5,'50%'],[.65,'65%'],[.8,'80%'],[.9,'90%']])}
  </section>
}
