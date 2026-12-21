import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { listen } from '@tauri-apps/api/event';
import { captureHotkey, eventHotkey, formatHotkey, modifiers } from './hotkey-capture';
import './hotkey-input.css';

export default function HotkeyInput({id,value,onChange,disabled=false,lang='es'}:{id:string;value:string;onChange:(value:string)=>void;disabled?:boolean;lang?:'es'|'en'}) {
  const t=(es:string,en:string)=>lang==='es'?es:en;
  const input=useRef<HTMLInputElement>(null), original=useRef(value), engaged=useRef(false), ready=useRef(false);
  const candidate=useRef<string|undefined>(undefined);
  const [listening,setListening]=useState(false),[held,setHeld]=useState(''),[error,setError]=useState('');
  const release=()=>{
    candidate.current=undefined;
    if(!engaged.current)return;
    engaged.current=false;ready.current=false;setListening(false);setHeld('');
    void captureHotkey(false).catch(e=>setError(String(e)));
  };
  useEffect(()=>{
    const blur=()=>input.current?.blur();window.addEventListener('blur',blur);window.addEventListener('pagehide',blur);
    return()=>{window.removeEventListener('blur',blur);window.removeEventListener('pagehide',blur);if(engaged.current){engaged.current=false;void captureHotkey(false).catch(()=>{});}};
  },[]);
  const changeRef=useRef(onChange);changeRef.current=onChange;
  // While capturing, the native keyboard hook swallows keys the WebView never sees
  // (Impr Pant, Copilot, <>) and reports them here in eventHotkey format.
  useEffect(()=>{
    if(!listening||!('__TAURI_INTERNALS__' in window))return;
    let alive=true;let unlisten:(()=>void)|undefined;
    void listen<string>('shortcut-captured',event=>{
      if(!alive||!engaged.current||typeof event.payload!=='string'||!event.payload)return;
      candidate.current=undefined;setHeld('');changeRef.current(event.payload);input.current?.blur();
    }).then(stop=>{if(alive)unlisten=stop;else stop();}).catch(()=>{});
    return()=>{alive=false;unlisten?.();};
  },[listening]);
  const keyDown=(e:KeyboardEvent<HTMLInputElement>)=>{
    if(e.key==='Tab'&&!e.ctrlKey&&!e.altKey&&!e.metaKey)return;
    e.preventDefault();e.stopPropagation();
    if(e.key==='Escape'){candidate.current=undefined;onChange(original.current);input.current?.blur();return;}
    if(!ready.current)return;
    const key=eventHotkey(e.nativeEvent);
    if(key){candidate.current=key;setHeld(formatHotkey(key));}
    else if(['Control','Alt','Shift','Meta'].includes(e.key))setHeld(formatHotkey(modifiers(e.nativeEvent).join('+'))+' + …');
  };
  return <div className="hotkey-field" data-listening={listening}>
    <input ref={input} id={id} type="text" readOnly disabled={disabled} autoComplete="off" spellCheck={false}
      value={held||formatHotkey(value)} placeholder={t('Presioná una combinación','Press a shortcut')} aria-describedby={`${id}-hint`} aria-invalid={!!error}
      onFocus={()=>{
        original.current=value;engaged.current=true;ready.current=!('__TAURI_INTERNALS__' in window);setError('');
        void captureHotkey(true).then(()=>{if(engaged.current){ready.current=true;setListening(true);}}).catch(e=>{if(engaged.current)setError(String(e));});
      }} onBlur={release} onKeyDown={keyDown} onKeyUp={e=>{if(ready.current&&!candidate.current&&(e.code==='PrintScreen'||e.key==='PrintScreen'||e.code==='Backquote'||e.key==='|'||e.key==='º'||e.key==='`'))candidate.current=eventHotkey(e.nativeEvent);if(candidate.current&&!['Control','Alt','Shift','Meta'].includes(e.key)){const key=candidate.current;candidate.current=undefined;input.current?.blur();onChange(key);}setHeld('');}}/>
    <span id={`${id}-hint`} role="status">{error||(listening?t('Presioná las teclas · Esc para cancelar','Press keys · Esc to cancel'):t('Hacé clic y presioná tu atajo','Click and press your shortcut'))}</span>
  </div>;
}
