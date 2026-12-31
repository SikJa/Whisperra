import type {Settings} from './client';

/** Local models that stream partial text while recording (local_asr.rs, `supports_streaming`). */
const STREAMING_LOCAL: Record<string, string> = {
  'tinyasr-en-es-it-pt': 'TinyASR (ES/EN/IT/PT)',
  'nemotron-3.5-asr': 'Nemotron 3.5 ASR',
  'parakeet-unified-en': 'Parakeet Unified English',
};

/** Streaming local models that run directly on CPU with no GPU required. */
const CPU_STREAMING_LOCAL = new Set<string>(['tinyasr-en-es-it-pt']);

const LOCAL_NAMES: Record<string, string> = {
  'parakeet-v3': 'Parakeet v3',
  ...STREAMING_LOCAL,
};

export type LiveTextSupport = {
  /** The chosen engine can write words on the pill while you speak. */
  live: boolean;
  /** One line about the current engine. */
  current: string;
};

/** Which engines put live words on the pill (engine.rs starts a stream only for these). */
export const LIVE_TEXT_ENGINES =
  'Texto en vivo: Claude, TinyASR en CPU (español, inglés, italiano y portugués, sin placa de video), ' +
  'y en GPU Nemotron 3.5 ASR (español y 26 idiomas más) o Parakeet Unified English (solo inglés). ' +
  'Parakeet v3, Groq, Codex, OpenAI, Deepgram y ElevenLabs transcriben al final: la píldora muestra las barras y después el estado de procesando.';

export function liveTextSupport(settings: Settings): LiveTextSupport {
  const incremental = settings.incrementalTranscription !== false;
  if ((settings.transcriptionEngine ?? 'groq') === 'local') {
    const id = settings.localModel ?? 'parakeet-v3';
    const name = LOCAL_NAMES[id] ?? 'tu modelo local';
    if (!STREAMING_LOCAL[id]) return {live: false, current: `Con ${name} vas a ver las barras; el texto aparece al terminar.`};
    if (!incremental) return {live: false, current: `${name} puede mostrar texto en vivo: activá la transcripción incremental en Transcripción.`};
    if (CPU_STREAMING_LOCAL.has(id)) {
      return {live: true, current: `Con ${name} el texto aparece mientras hablás directo en CPU, sin placa de video.`};
    }
    return {live: true, current: `Con ${name} el texto aparece mientras hablás si la placa de video lo corre; en CPU se ven las barras.`};
  }
  const activeId = (settings.activeSttProfile ?? '').trim() || 'groq';
  const profile = (settings.sttProfiles ?? []).find(item => item.id === activeId);
  if (profile?.kind === 'claude') {
    if (!incremental) return {live: false, current: 'Claude puede mostrar texto en vivo: activá la transcripción incremental en Transcripción.'};
    return {live: true, current: 'Con Claude el texto aparece mientras hablás.'};
  }
  const name = profile?.name?.trim() || 'Groq';
  return {live: false, current: `Con ${name} vas a ver las barras; el texto aparece al terminar.`};
}
