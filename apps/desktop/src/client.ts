import { invoke } from "@tauri-apps/api/core";
import { finishHotkeyCapture } from './hotkey-capture';
import {BUNDLED_WALLPAPER,DEFAULT_APP_BACKGROUND,DEFAULT_APP_THEME} from './app-theme-data';
export const native = "__TAURI_INTERNALS__" in window;
export type SttProviderKind = "openai_compat" | "deepgram" | "elevenlabs" | "codex" | "claude";
export type SttAuthMode = "bearer" | "token" | "xi_api_key" | "header" | "none";
export type SttProfile = {
  id: string;
  name: string;
  kind: SttProviderKind;
  baseUrl: string;
  model: string;
  authMode: SttAuthMode;
  authHeader: string;
  extraHeaders: Record<string, string>;
  responseFormat: "auto" | "verbose_json" | "json" | "text";
  timeoutSecs: number;
};
export type SttProfileStatus = { id: string; hasKey: boolean };
export type SttTestResult = { ok: boolean; status: number; latencyMs: number; message: string };
export type GpuFailure = { device: string; driver: string; reason: string; at: number };
export type StorageUsage = {
  recordingsBytes: number;
  screenRecordingsBytes: number;
  sharedBytes: number;
  libraryBytes: number;
  modelsBytes: number;
  tempBytes: number;
  totalBytes: number;
};
export type CleanSummary = {
  recordingsRemoved: number;
  historyRemoved: number;
  screenRemoved: number;
  sharedRemoved: number;
  tempRemoved: number;
  orphansRemoved: number;
  freedBytes: number;
};
export type MemoryStats = {
  processCount: number;
  workingSetMb: number;
  privateMb: number;
  rustMb: number;
  webviewMb: number;
  openWindows: string[];
  systemTotalMb: number;
  systemAvailableMb: number;
  lowMemory: boolean;
  cpuPercent?: number;
  gpuLabel?: string;
  gpuPercent?: number;
  gpuMemoryMb?: number;
};
export type Settings = { model: string; language: string; hotkey: string; color: string; pattern: "wave" | "stairs"; placement: "right" | "left" | "top" | "bottom"; autoCopy: boolean; autoPaste: boolean; soundTheme: string; sounds: boolean; soundVolume?: number; recorderScale: number; dictationArtwork?: "original" | "metallic" | "realistic"; metallicColor?: string; metallicOriginal?: boolean; artworkColors?: Record<string, string>; appTheme?: string; appBackground?: string; appBackgroundImage?: string; appBackgroundDim?: number; trimSilence: boolean; watchdog: boolean; incrementalTranscription: boolean; microphone?: string; transcriptionEngine?: "groq" | "cloud" | "local"; localModel?: string; modelsDir?: string; activeSttProfile?: string; sttProfiles?: SttProfile[]; spokenFormatting?: boolean; autoStopSecs?: number; lowMemoryMode?: boolean; smartPauseChunking?: boolean; dictationAudioRetentionHours?: number; dictationTextRetentionDays?: number; storageQuotaMb?: number };
export type Rule = { id: string; source: string; target: string; enabled: boolean };
export type Transcript = { id: string; timestamp: string; text: string };
export type Snapshot = { settings: Settings; rules: Rule[]; history: Transcript[]; keyConfigured: boolean; logs: string[]; native: boolean };
const defaults: Snapshot = { settings: { model: "whisper-large-v3-turbo", language: "es", hotkey: "|", color: "#000000", pattern: "wave", placement: "right", autoCopy: true, autoPaste: true, soundTheme: 'cristal', sounds: true, soundVolume: 0.7, recorderScale: .85, dictationArtwork: "original", metallicColor: "#ffffff", metallicOriginal: true, artworkColors: {}, appTheme:DEFAULT_APP_THEME, appBackground:DEFAULT_APP_BACKGROUND, appBackgroundImage:BUNDLED_WALLPAPER, appBackgroundDim:74, trimSilence: true, watchdog: true, incrementalTranscription: true, microphone: "", transcriptionEngine: "groq", localModel: "parakeet-v3", modelsDir: "", activeSttProfile: "groq", sttProfiles: [], spokenFormatting: false, autoStopSecs: 0, lowMemoryMode: false, smartPauseChunking: true, dictationAudioRetentionHours: 48, dictationTextRetentionDays: 30, storageQuotaMb: 2048 }, rules: [], history: [], keyConfigured: false, logs: [], native: false };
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
export async function sttProfileStatuses(): Promise<SttProfileStatus[]> {
  if (!native) return [];
  const res = await invoke<SttProfileStatus[]>("stt_profile_statuses");
  return Array.isArray(res) ? res : [];
}
export async function saveSttProfileKey(profileId: string, key: string): Promise<void> {
  if (!native) throw Error("La clave solo se guarda desde la app nativa, nunca en esta vista previa.");
  await invoke("save_stt_profile_key", { profileId, key });
}
export async function deleteSttProfileKey(profileId: string): Promise<void> {
  if (!native) throw Error("Solo disponible en la app nativa.");
  await invoke("delete_stt_profile_key", { profileId });
}
export async function testSttProfile(profile: SttProfile, keyOverride?: string): Promise<SttTestResult> {
  if (!native) throw Error("La prueba de conexión requiere la app nativa.");
  return invoke<SttTestResult>("test_stt_profile", {
    profile,
    keyOverride: keyOverride?.trim() ? keyOverride.trim() : null,
  });
}
export async function gpuHealthStatus(): Promise<GpuFailure[]> {
  if (!native) return [];
  const res = await invoke<GpuFailure[]>("gpu_health_status");
  return Array.isArray(res) ? res : [];
}
export async function gpuHealthReset(): Promise<void> {
  if (!native) return;
  await invoke("gpu_health_reset");
}
export async function storageUsage(): Promise<StorageUsage | null> {
  if (!native) return null;
  const res = await invoke<StorageUsage>("storage_usage");
  return res ?? null;
}
export async function storageCleanNow(): Promise<CleanSummary | null> {
  if (!native) return null;
  const res = await invoke<CleanSummary>("storage_clean_now");
  return res ?? null;
}
export async function memoryStats(): Promise<MemoryStats | null> {
  if (!native) return null;
  const res = await invoke<MemoryStats>("memory_stats");
  return res ?? null;
}
export async function memoryReleaseIdle(): Promise<MemoryStats | null> {
  if (!native) return null;
  const res = await invoke<MemoryStats>("memory_release_idle");
  return res ?? null;
}

// Dictation delivery options (clipboard restoration, extra shortcuts, per-mode and
// per-app/site rules). Additive: stored apart from `Settings`.
export type PasteKeys = "ctrlV" | "ctrlShiftV" | "shiftInsert";
export type ModeChoice = "inherit" | "paste" | "copy";
export type DictationMode = "toggle" | "hold" | "send" | "edit" | "repeat";
export type AppRule = {
  id: string; enabled: boolean; label: string; app: string; site: string;
  delivery: "inherit" | "paste" | "copy" | "none";
  pasteKeys: "inherit" | PasteKeys;
  clipboard: "inherit" | "keep" | "restore";
  allowSend: boolean;
};
export type DictationOptions = {
  version: number; restoreClipboard: boolean; restoreDelayMs: number; notifyDeliveryFailure: boolean;
  holdHotkey: string; sendHotkey: string; editHotkey: string; pasteLastHotkey: string; copyLastHotkey: string;
  terminalCompat: boolean; allowSendInTerminals: boolean;
  modes: Record<DictationMode, ModeChoice>; rules: AppRule[];
};
export type DictationDelivery = {
  at: number; mode: DictationMode; outcome: "pasted" | "sent" | "copied" | "saved" | "failed";
  message: string; rule: string | null; keys: PasteKeys | null; app: string | null; site: string | null;
};
export type DictationStatus = {
  platform: "windows" | "macos"; clipboardRestoreSupported: boolean; appRulesSupported: boolean;
  editSupported: boolean; sendSupported: boolean; recoverySecondsLeft: number | null;
  clipboardLast: string | null; clipboardPartial: boolean; last: DictationDelivery | null;
};
export const defaultDictationOptions: DictationOptions = {
  version: 1, restoreClipboard: false, restoreDelayMs: 1000, notifyDeliveryFailure: true,
  holdHotkey: "", sendHotkey: "", editHotkey: "", pasteLastHotkey: "", copyLastHotkey: "",
  terminalCompat: true, allowSendInTerminals: false,
  modes: { toggle: "inherit", hold: "inherit", send: "paste", edit: "paste", repeat: "paste" }, rules: [],
};
const DICTATION_PREVIEW_KEY = "whispera-v2-dictation-options";
function previewDictationOptions(): DictationOptions {
  try {
    const saved = JSON.parse(localStorage.getItem(DICTATION_PREVIEW_KEY) || "null");
    if (saved) return { ...defaultDictationOptions, ...saved, modes: { ...defaultDictationOptions.modes, ...saved.modes } };
  } catch { /* Invalid preview storage falls back to defaults. */ }
  return structuredClone(defaultDictationOptions);
}
export async function dictationOptions(): Promise<DictationOptions> {
  if (!native) return previewDictationOptions();
  const value = await invoke<DictationOptions>("dictation_options_get");
  return { ...defaultDictationOptions, ...value, modes: { ...defaultDictationOptions.modes, ...value?.modes } };
}
export async function saveDictationOptions(options: DictationOptions): Promise<DictationOptions> {
  if (!native) { try { localStorage.setItem(DICTATION_PREVIEW_KEY, JSON.stringify(options)); } catch { /* Optional preview persistence. */ } return structuredClone(options); }
  await finishHotkeyCapture();
  return invoke<DictationOptions>("dictation_options_save", { options });
}
export async function dictationStatus(): Promise<DictationStatus | null> {
  if (!native) return null;
  return (await invoke<DictationStatus>("dictation_options_status")) ?? null;
}
export async function recoverDictationClipboard(): Promise<void> {
  if (!native) throw Error("Solo disponible en la app nativa.");
  await invoke("dictation_clipboard_recover");
}
export async function copyLastDictation(): Promise<void> {
  if (!native) throw Error("Solo disponible en la app nativa.");
  await invoke("dictation_copy_last");
}
