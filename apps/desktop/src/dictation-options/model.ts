import type { AppRule, DictationMode, DictationOptions, DictationStatus, ModeChoice } from '../client';

export type HotkeyField = 'holdHotkey' | 'sendHotkey' | 'editHotkey' | 'pasteLastHotkey' | 'copyLastHotkey';

export const HOTKEYS: readonly { field: HotkeyField; label: string; hint: string }[] = [
  { field: 'holdHotkey', label: 'Mantener para hablar', hint: 'Graba mientras lo mantenés apretado y se detiene al soltarlo.' },
  { field: 'sendHotkey', label: 'Dictar y enviar', hint: 'Pega y presiona Enter solo si comprueba que el texto llegó al campo original. Nunca en terminales salvo con una regla.' },
  { field: 'editHotkey', label: 'Reemplazar la selección', hint: 'Dictá con texto seleccionado: lo reemplaza solo si la selección sigue igual. Se compara una huella, nunca se guarda el texto.' },
  { field: 'pasteLastHotkey', label: 'Pegar el último dictado', hint: 'Lo pega en el campo que tengas al frente.' },
  { field: 'copyLastHotkey', label: 'Copiar el último dictado', hint: 'Lo deja en el portapapeles sin pegarlo.' },
];

export const MODES: readonly { mode: DictationMode; label: string }[] = [
  { mode: 'toggle', label: 'Atajo principal' },
  { mode: 'hold', label: 'Mantener para hablar' },
  { mode: 'send', label: 'Dictar y enviar' },
  { mode: 'edit', label: 'Reemplazar la selección' },
  { mode: 'repeat', label: 'Pegar el último dictado' },
];

export const MODE_OPTIONS: readonly { value: ModeChoice; label: string }[] = [
  { value: 'inherit', label: 'Según Pegar y Copiar' },
  { value: 'paste', label: 'Pegar siempre' },
  { value: 'copy', label: 'Solo copiar' },
];

export const DELIVERY_OPTIONS: readonly { value: AppRule['delivery']; label: string }[] = [
  { value: 'inherit', label: 'Como el modo' },
  { value: 'paste', label: 'Pegar' },
  { value: 'copy', label: 'Solo copiar' },
  { value: 'none', label: 'Solo guardar' },
];

export const KEYS_OPTIONS: readonly { value: AppRule['pasteKeys']; label: string }[] = [
  { value: 'inherit', label: 'Automático' },
  { value: 'ctrlV', label: 'Ctrl + V' },
  { value: 'ctrlShiftV', label: 'Ctrl + Shift + V' },
  { value: 'shiftInsert', label: 'Shift + Insert' },
];

export const CLIPBOARD_OPTIONS: readonly { value: AppRule['clipboard']; label: string }[] = [
  { value: 'inherit', label: 'Como el ajuste general' },
  { value: 'keep', label: 'Conservar el dictado' },
  { value: 'restore', label: 'Restaurar lo anterior' },
];

export const DELAY_OPTIONS = [
  { value: '500', label: '0,5 s' },
  { value: '1000', label: '1 s' },
  { value: '2000', label: '2 s' },
  { value: '3000', label: '3 s' },
  { value: '5000', label: '5 s' },
] as const;

/** Same reduction the engine applies to a typed site. Empty when it is not a host. */
export function normalizeSite(input: string): string {
  let value = input.trim().toLowerCase().replace(/^https?:\/\//, '').replace(/^\*\./, '');
  value = value.split(/[/?#]/)[0].split(':')[0];
  const valid = /^[a-z0-9.-]{1,253}$/.test(value) && !value.startsWith('.') && !value.endsWith('.') && !value.includes('..');
  return valid ? value : '';
}

export function normalizeApp(input: string): string {
  return input.trim().split(/[\\/]/).pop()!.trim().toLowerCase();
}

/** First problem a rule has, in the words the engine would use; empty when valid. */
export function ruleProblem(rule: AppRule): string {
  const app = normalizeApp(rule.app);
  if (/[\s:*?"<>|]/.test(app)) return 'Escribí el nombre del programa, por ejemplo code.exe';
  if (rule.site.trim() && !normalizeSite(rule.site)) return 'Escribí el sitio como dominio, por ejemplo mail.google.com';
  if (!app && !rule.site.trim()) return 'Indicá un programa o un sitio';
  return '';
}

/** Two extra shortcuts with the same combination: the engine would reject the save. */
export function duplicateHotkey(options: DictationOptions): string {
  const seen = new Map<string, string>();
  for (const { field, label } of HOTKEYS) {
    const value = options[field].trim().toLowerCase();
    if (!value) continue;
    const other = seen.get(value);
    if (other) return `${label} coincide con ${other}`;
    seen.set(value, label);
  }
  return '';
}

export function newRule(app = '', site = ''): AppRule {
  const id = typeof crypto !== 'undefined' && 'randomUUID' in crypto ? crypto.randomUUID() : `rule-${Date.now()}`;
  return { id, enabled: true, label: '', app, site, delivery: 'inherit', pasteKeys: 'inherit', clipboard: 'inherit', allowSend: false };
}

const CLIPBOARD_OUTCOMES: Record<string, string> = {
  scheduled: 'Se va a restaurar en un momento.',
  restored: 'Se restauró lo que había antes.',
  changed: 'No se restauró: copiaste algo nuevo y se respetó.',
  sensitive: 'No se restauró: era contenido protegido (por ejemplo de un gestor de contraseñas).',
  tooLarge: 'No se restauró: el contenido anterior era demasiado grande.',
  unsupported: 'No se restauró: el contenido anterior no tenía formatos compatibles.',
  busy: 'No se restauró: otra aplicación tenía el portapapeles ocupado.',
  superseded: 'Un dictado más nuevo se hizo cargo de la restauración.',
  failed: 'No se pudo restaurar. Podés recuperarlo con el botón.',
  recovery: 'El pegado falló: el dictado quedó copiado y lo anterior se puede recuperar.',
};
export function clipboardOutcome(code: string | null): string {
  return code ? CLIPBOARD_OUTCOMES[code] ?? '' : '';
}

const OUTCOMES: Record<string, string> = {
  pasted: 'Pegado', sent: 'Pegado y enviado', copied: 'Copiado', saved: 'Guardado sin copiar', failed: 'No se pudo entregar',
};
export function deliverySummary(status: DictationStatus | null): string {
  const last = status?.last;
  if (!last) return '';
  const where = [last.app, last.site].filter(Boolean).join(' · ');
  return [OUTCOMES[last.outcome] ?? last.outcome, where, last.message].filter(Boolean).join(' — ');
}
