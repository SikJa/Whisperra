import ChoiceMenu from './shared/ui/ChoiceMenu';
import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { native } from "./client";
import WhisperaSelect from './WhisperaSelect';

// Devices are re-read on focus so a headset plugged in later appears without reopening.
export function MicrophoneSelect({ value, onChange }: { value: string; onChange: (value: string) => void }) {
  const [devices, setDevices] = useState<string[]>([]);
  const load = () => { if (native) void invoke<string[]>("audio_input_devices").then(list => setDevices(Array.isArray(list) ? list : [])).catch(() => setDevices([])); };
  useEffect(load, []);
  useEffect(()=>{
    if(native||!location.pathname.endsWith('/ajustes.html'))return
    let live=true
    const refresh=()=>void navigator.mediaDevices?.enumerateDevices().then(list=>{
      if(live)setDevices([...new Set(list.filter(d=>d.kind==='audioinput'&&d.deviceId!=='default'&&d.label).map(d=>d.label))])
    }).catch(()=>{})
    refresh()
    navigator.mediaDevices?.addEventListener('devicechange',refresh)
    return ()=>{live=false;navigator.mediaDevices?.removeEventListener('devicechange',refresh)}
  },[])
  if(!native&&location.pathname.endsWith('/ajustes.html'))return <div className="form-row"><label htmlFor="microphone">Micrófono</label><div className="q-field">
    <ChoiceMenu id="microphone" label="Micrófono" value={value} onChange={onChange} options={[{value:'',label:'Predeterminado'},...[...new Set([value,...devices].filter(Boolean))].map(label=>({value:label,label}))]}/>
  </div></div>
  const missing = Boolean(value) && devices.length > 0 && !devices.includes(value);
  return <div className="form-row">
    <label htmlFor="microphone">Micrófono<span>{missing ? "No está conectado: se usa el predeterminado." : "Se usa al dictar."}</span></label>
    <WhisperaSelect id="microphone" label="Micrófono" value={value} onFocus={load} onChange={onChange}
      options={[{value:'',label:'Predeterminado del sistema'},...(value&&!devices.includes(value)?[{value,label:value}]:[]),...devices.map(device=>({value:device,label:device}))]}/>
  </div>;
}
