import ChoiceMenu from './shared/ui/ChoiceMenu';
import {useId} from 'react';
import './whispera-select.css';

export type SelectOption<T extends string> = {value:T;label:string};
type OptionGroup<T extends string> = {label:string;options:readonly SelectOption<T>[]};

export default function WhisperaSelect<T extends string>({
  id,label,value,options=[],groups,placeholder,onChange,disabled,onFocus
}:{
  id?:string; label:string; value:T|null; options?:readonly SelectOption<T>[];
  groups?:readonly OptionGroup<T>[]; placeholder?:string; onChange:(value:T)=>void;
  disabled?:boolean; onFocus?:()=>void;
}){
  const fallbackId=useId()
  const entries=groups?groups.flatMap(group=>group.options.map(option=>({...option,group:group.label}))):[...options]
  return <div className="q-field whispera-select"><ChoiceMenu id={id??fallbackId} label={label} options={entries}
    value={value} placeholder={placeholder} disabled={disabled} onFocus={onFocus} onChange={v=>onChange(v as T)}/></div>
}
