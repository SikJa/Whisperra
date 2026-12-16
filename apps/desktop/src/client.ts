import { invoke } from "@tauri-apps/api/core";
import { finishHotkeyCapture } from './hotkey-capture';
import {BUNDLED_WALLPAPER,DEFAULT_APP_BACKGROUND,DEFAULT_APP_THEME} from './app-theme-data';
export const native = "__TAURI_INTERNALS__" in window;
export type Settings = { model: string; language: string; hotkey: string; color: string; pattern: "wave" | "stairs"; placement: "right" | "left" | "top" | "bottom"; autoCopy: boolean; autoPaste: boolean; soundTheme: string; sounds: boolean; recorderScale: number; dictationArtwork?: "original" | "metallic" | "realistic"; metallicColor?: string; metallicOriginal?: boolean; artworkColors?: Record<string, string>; appTheme?: string; appBackground?: string; appBackgroundImage?: string; appBackgroundDim?: number; trimSilence: boolean; watchdog: boolean; incrementalTranscription: boolean; microphone?: string; transcriptionEngine?: "groq" | "local"; localModel?: string; modelsDir?: string };
export type Rule = { id: string; source: string; target: string; enabled: boolean };
export type Transcript = { id: string; timestamp: string; text: string };
export type Snapshot = { settings: Settings; rules: Rule[]; history: Transcript[]; keyConfigured: boolean; logs: string[]; native: boolean };
const defaults: Snapshot = { settings: { model: "whisper-large-v3-turbo", language: "es", hotkey: "|", color: "#000000", pattern: "wave", placement: "right", autoCopy: true, autoPaste: true, soundTheme: 'cristal', sounds: true, recorderScale: .85, dictationArtwork: "original", metallicColor: "#ffffff", metallicOriginal: true, artworkColors: {}, appTheme:DEFAULT_APP_THEME, appBackground:DEFAULT_APP_BACKGROUND, appBackgroundImage:BUNDLED_WALLPAPER, appBackgroundDim:74, trimSilence: true, watchdog: true, incrementalTranscription: true, microphone: "", transcriptionEngine: "groq", localModel: "parakeet-v3", modelsDir: "" }, rules: [], history: [], keyConfigured: false, logs: [], native: false };
let preview: Snapshot = structuredClone(defaults);
try {
  const stored=localStorage.getItem("whispera-v2-preview");
  if(stored) {
    const saved=JSON.parse(stored);
    const settings=saved.settings?{...defaults.settings,color:"#9024DC",appTheme:"plum",appBackground:"",appBackgroundImage:"",...saved.settings}:defaults.settings;
    preview={...defaults,...saved,settings,native:false,keyConfigured:false};
  }
} catch { /* Keep empty preview on invalid storage. */ }
const persist = () => { try { localStorage.setItem("whispera-v2-preview", JSON.stringify(preview)); } catch { /* Optional preview persistence. */ } };
export async function snapshot(): Promise<Snapshot> { if(native)return invoke("snapshot"); return structuredClone({...preview,settings:{...defaults.settings,...preview.settings}}); }
export async function readSettings(): Promise<Settings> { return native ? invoke('read_settings') : structuredClone({...defaults.settings,...preview.settings}); }
export async function saveTranscript(id:string,text:string) {
  if(!text.trim())throw Error('La transcripción no puede quedar vacía.');
  if(native)await invoke('save_transcript',{id,text});
  else{preview.history=preview.history.map(item=>item.id===id?{...item,text}:item);persist();}
}
export async function saveSettings(settings: Settings) { if (native) { await finishHotkeyCapture(); await invoke("save_settings", { settings }); } else { preview.settings = settings; persist(); } }
export async function readRules(): Promise<Rule[]> { return native ? invoke('read_rules') : structuredClone(preview.rules); }
export async function saveRules(rules: Rule[], expectedRules: Rule[]) {
  const seen = new Set<string>();
  for(const r of rules){const key=r.source.trim().toLowerCase(); if(!key||!r.target.trim())throw Error('Completá ambos campos.'); if(key===r.target.trim().toLowerCase())throw Error('La corrección debe cambiar la palabra.'); if(seen.has(key))throw Error('Ya existe una regla para esa palabra.'); seen.add(key);}
  if (native) await invoke("save_rules", { rules, expectedRules }); else { preview.rules = rules; persist(); }
}
export async function saveKey(key: string) { if (!native) throw Error("La clave solo se guarda desde la app nativa, nunca en esta vista previa."); await invoke("save_api_key", { key }); }
export async function transcribeFile() {
  if (!native) throw Error("La transcripción de archivos requiere la app nativa.");
  const { open } = await import("@tauri-apps/plugin-dialog");
  const path = await open({ multiple: false, filters: [{ name: "Audio", extensions: ["wav", "mp3", "m4a", "ogg", "opus", "webm", "flac", "aac", "wma", "mp4", "mkv", "mov", "avi"] }] });
  if (!path) return;
  return invoke<string>("transcribe_file", { path });
}
export async function importLegacy() {
  if (!native) throw Error("La importación requiere la app nativa.");
  const { open } = await import("@tauri-apps/plugin-dialog");
  const path = await open({ directory: true, multiple: false, title: "Seleccionar carpeta .local de Whispera anterior" });
  if (path) return invoke<string>("import_legacy", { path });
}
export async function importKey() {
  if (!native) throw Error("La importación requiere la app nativa.");
  const { open } = await import("@tauri-apps/plugin-dialog");
  const path = await open({ directory: true, multiple: false, title: "Seleccionar carpeta .local de Whispera anterior" });
  if (path) await invoke("import_groq_key", { path });
}
