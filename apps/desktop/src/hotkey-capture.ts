import { invoke } from '@tauri-apps/api/core';
import { isMac, isWindows } from './platform';

// Serialize focus changes so moving between fields cannot leave shortcuts paused.
let pending: Promise<unknown> = Promise.resolve();
export function captureHotkey(active: boolean) {
  if (!('__TAURI_INTERNALS__' in window)) return Promise.resolve();
  pending = pending.catch(() => {}).then(() => invoke('shortcut_capture', { active }));
  return pending;
}
export async function finishHotkeyCapture() { await captureHotkey(false); }

const names: Record<string,string> = {
  control:'Ctrl', ctrl:'Ctrl', alt:isMac?'Option':'Alt', shift:'Shift', super:isMac?'Cmd':isWindows?'Win':'Super', meta:isMac?'Cmd':isWindows?'Win':'Super',
  space:'Espacio', enter:'Enter', escape:'Esc', backspace:'Retroceso', delete:'Supr',
  arrowup:'↑', arrowdown:'↓', arrowleft:'←', arrowright:'→',
  equal:'=', minus:'−', comma:',', period:'.', slash:'/', backslash:'\\',
  semicolon:';', quote:"'", backquote:'`', bracketleft:'[', bracketright:']',
  printscreen:'Impr Pant', intlbackslash:'<',
};
export function formatHotkey(value: string) {
  if(value==='+')return '+';
  if(value==='Shift+Super+F23')return 'Copilot';
  return value.split('+').map(part => names[part.toLowerCase()] ?? part.replace(/^Key|^Digit/i,'').toUpperCase()).join(' + ');
}
export function modifiers(e: Pick<KeyboardEvent,'ctrlKey'|'altKey'|'shiftKey'|'metaKey'>) {
  return [e.ctrlKey&&'Control',e.altKey&&'Alt',e.shiftKey&&'Shift',e.metaKey&&'Super'].filter(Boolean) as string[];
}
// Chromium may omit code for a layout-specific key or deliver only its keyup.
const oemCodes:Record<number,string>={
  186:'Semicolon',187:'Equal',188:'Comma',189:'Minus',190:'Period',191:'Slash',
  192:'Backquote',219:'BracketLeft',220:'Backslash',221:'BracketRight',222:'Quote',226:'IntlBackslash',
};
export function eventHotkey(e: KeyboardEvent): string | undefined {
  if (e.isComposing || e.repeat || e.getModifierState('AltGraph')) return;
  const held = modifiers(e);
  // Windows RegisterHotKey uses virtual keys, not DOM scan codes. For a bare
  // printable key, preserve its character so native VkKeyScanW uses the layout.
  // In Latin American layouts, code=Backquote/key="|" is VK_OEM_5, not VK_OEM_3.
  if (isWindows && !held.length && /^(Key[A-Z]|Digit[0-9]|Backquote|Backslash|Bracket(Left|Right)|Comma|Equal|Minus|Period|Quote|Semicolon|Slash|IntlBackslash)$/.test(e.code) && e.key.length === 1 && e.key !== ' ') return e.key;
  // macOS and Linux map physical codes explicitly; modified combinations retain their
  // existing named-key representation.
  let code=e.code;
  if(isWindows){
    if((!code||code==='Unidentified')&&!held.length&&['|','º','¬','`'].includes(e.key))return e.key;
    if(oemCodes[e.keyCode]&&(!code||code==='Unidentified'||e.key==='Dead'||held.length))code=oemCodes[e.keyCode];
  }
  // Virtual/accessibility keyboards may omit the scan code. Keep physical codes
  // authoritative and only recover keys with an unambiguous native equivalent.
  if (!code || code === 'Unidentified') {
    if (/^[a-z]$/i.test(e.key)) code=`Key${e.key.toUpperCase()}`;
    else if (/^[0-9]$/.test(e.key)) code=`Digit${e.key}`;
    else if (e.key === ' ') code='Space';
    else if (/^(F([1-9]|1[0-9]|2[0-4])|Enter|Tab|Backspace|Delete|Insert|Home|End|PageUp|PageDown|Arrow(Up|Down|Left|Right)|CapsLock|NumLock|ScrollLock|PrintScreen|Pause)$/.test(e.key)) code=e.key;
  }
  if (!/^(Key[A-Z]|Digit[0-9]|F([1-9]|1[0-9]|2[0-4])|Numpad([0-9]|Add|Subtract|Multiply|Divide|Decimal|Enter|Equal)|Space|Enter|Tab|Backspace|Delete|Insert|Home|End|PageUp|PageDown|Arrow(Up|Down|Left|Right)|IntlBackslash|Backquote|Backslash|Bracket(Left|Right)|Comma|Equal|Minus|Period|Quote|Semicolon|Slash|CapsLock|NumLock|ScrollLock|PrintScreen|Pause)$/.test(code)) return;
  return [...held,code].join('+');
}
