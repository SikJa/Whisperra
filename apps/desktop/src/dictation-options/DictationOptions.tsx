import { useCallback, useEffect, useRef, useState } from 'react';
import { ClipboardCopy, LoaderCircle, Plus, RotateCcw, Trash2, X } from 'lucide-react';
import * as api from '../client';
import type { AppRule, DictationOptions as Options, DictationStatus } from '../client';
import { SettingsSwitch } from '../ResourceControls';
import WhisperaSelect from '../WhisperaSelect';
import HotkeyInput from '../HotkeyInput';
import {
  CLIPBOARD_OPTIONS, DELAY_OPTIONS, DELIVERY_OPTIONS, HOTKEYS, KEYS_OPTIONS, MODES, MODE_OPTIONS,
  clipboardOutcome, deliverySummary, duplicateHotkey, newRule, normalizeApp, normalizeSite, ruleProblem,
} from './model';
import './dictation-options.css';

const CLIPBOARD_MODE = [
  { value: 'keep', label: 'Conservar el dictado' },
  { value: 'restore', label: 'Restaurar lo que había antes' },
] as const;

function RuleEditor({ rule, disabled, onCommit, onRemove }: {
  rule: AppRule; disabled: boolean; onCommit: (rule: AppRule) => void; onRemove: () => void;
}) {
  const [app, setApp] = useState(rule.app);
  const [site, setSite] = useState(rule.site);
  useEffect(() => { setApp(rule.app); setSite(rule.site); }, [rule.app, rule.site]);
  const draft = { ...rule, app: normalizeApp(app), site: site.trim() ? normalizeSite(site) || site.trim() : '' };
  const problem = ruleProblem({ ...rule, app, site });
  const commitText = () => {
    if (problem) return;
    if (draft.app !== rule.app || draft.site !== rule.site) onCommit(draft);
  };
  const name = rule.site || rule.app || 'Nueva regla';
  return <div className="dictation-rule" data-enabled={rule.enabled}>
    <div className="dictation-rule-head">
      <strong>{name}</strong>
      <SettingsSwitch id={`rule-on-${rule.id}`} label={`Regla activa: ${name}`} checked={rule.enabled} disabled={disabled}
        onChange={enabled => onCommit({ ...rule, enabled })} />
      <button type="button" className="local-model-action" data-variant="ghost" aria-label={`Quitar la regla ${name}`}
        disabled={disabled} onClick={onRemove}><Trash2 size={14} /></button>
    </div>
    <div className="dictation-rule-fields">
      <label>Programa
        <input type="text" value={app} placeholder="chrome.exe" spellCheck={false} autoComplete="off" disabled={disabled}
          aria-invalid={Boolean(problem)} onChange={e => setApp(e.target.value)} onBlur={commitText}
          onKeyDown={e => { if (e.key === 'Enter') e.currentTarget.blur(); }} />
      </label>
      <label>Sitio (opcional)
        <input type="text" value={site} placeholder="mail.google.com" spellCheck={false} autoComplete="off" disabled={disabled}
          aria-invalid={Boolean(problem)} onChange={e => setSite(e.target.value)} onBlur={commitText}
          onKeyDown={e => { if (e.key === 'Enter') e.currentTarget.blur(); }} />
      </label>
      <div className="dictation-rule-select"><span>Entrega</span>
        <WhisperaSelect label={`Entrega en ${name}`} value={rule.delivery} options={DELIVERY_OPTIONS} disabled={disabled}
          onChange={delivery => onCommit({ ...rule, delivery })} />
      </div>
      <div className="dictation-rule-select"><span>Teclas de pegado</span>
        <WhisperaSelect label={`Teclas de pegado en ${name}`} value={rule.pasteKeys} options={KEYS_OPTIONS} disabled={disabled}
          onChange={pasteKeys => onCommit({ ...rule, pasteKeys })} />
      </div>
      <div className="dictation-rule-select"><span>Portapapeles</span>
        <WhisperaSelect label={`Portapapeles en ${name}`} value={rule.clipboard} options={CLIPBOARD_OPTIONS} disabled={disabled}
          onChange={clipboard => onCommit({ ...rule, clipboard })} />
      </div>
      <div className="dictation-rule-select"><span>Permitir Enter</span>
        <SettingsSwitch id={`rule-send-${rule.id}`} label={`Permitir Dictar y enviar en ${name}`} checked={rule.allowSend} disabled={disabled}
          onChange={allowSend => onCommit({ ...rule, allowSend })} />
      </div>
    </div>
    {problem && <p className="dictation-problem" role="alert">{problem}</p>}
  </div>;
}

/** Dictation delivery: clipboard, extra shortcuts, per-mode pasting and app/site rules. */
export default function DictationOptions({section}:{section?:'keys'|'paste'|'rules'}={}) {
  const [options, setOptions] = useState<Options | null>(null);
  const [status, setStatus] = useState<DictationStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');
  // New rules stay here until they name a program or a site; the engine rejects empty ones.
  const [drafts, setDrafts] = useState<AppRule[]>([]);
  const queue = useRef<Promise<unknown>>(Promise.resolve());
  const confirmed = useRef<Options | null>(null);

  const refreshStatus = useCallback(() => {
    void api.dictationStatus().then(setStatus).catch(() => {});
  }, []);

  useEffect(() => {
    let alive = true;
    void api.dictationOptions().then(value => {
      if (!alive) return;
      confirmed.current = value; setOptions(value);
    }).catch(reason => { if (alive) setError(`No se pudieron leer las opciones de dictado. ${String(reason)}`); });
    refreshStatus();
    const timer = window.setInterval(() => { if (document.visibilityState === 'visible') refreshStatus(); }, 4000);
    return () => { alive = false; window.clearInterval(timer); };
  }, [refreshStatus]);

  /** Saves in order; a rejected change goes back to the last saved state. */
  const commit = useCallback((next: Options) => {
    const duplicate = duplicateHotkey(next);
    if (duplicate) { setError(duplicate); return; }
    setOptions(next); setError(''); setNotice(''); setBusy(true);
    queue.current = queue.current.catch(() => {}).then(async () => {
      try {
        const saved = await api.saveDictationOptions(next);
        confirmed.current = saved; setOptions(saved); setNotice(section?'':'Guardado automáticamente.');
      } catch (reason) {
        setError(String(reason).replace(/^Error: /, ''));
        if (confirmed.current) setOptions(confirmed.current);
      } finally { setBusy(false); }
    });
  }, []);

  if (!options) return <>
    <h3>Entrega del dictado</h3>
    {error ? <p role="alert">{error}</p> : <p className="local-hint">Cargando…</p>}
  </>;

  const patch = (change: Partial<Options>) => commit({ ...options, ...change });
  const windowsOnly = status !== null && status.platform !== 'windows';
  const recovery = status?.recoverySecondsLeft ?? null;
  const lastTarget = status?.last?.app ?? null;
  const lastSite = status?.last?.site ?? null;
  const hasRuleFor = (app: string | null, site: string | null) => options.rules.some(rule =>
    site ? rule.site === site : !rule.site && rule.app === app);
  const commitDraft = (next: AppRule) => {
    if (ruleProblem(next)) { setDrafts(list => list.map(item => item.id === next.id ? next : item)); return; }
    setDrafts(list => list.filter(item => item.id !== next.id));
    patch({ rules: [...options.rules, next] });
  };

  async function recover() {
    setError(''); setNotice('');
    try { await api.recoverDictationClipboard(); setNotice('Se recuperó el portapapeles anterior.'); }
    catch (reason) { setError(String(reason).replace(/^Error: /, '')); }
    refreshStatus();
  }
  async function copyLast() {
    setError(''); setNotice('');
    try { await api.copyLastDictation(); setNotice('Último dictado copiado.'); }
    catch (reason) { setError(String(reason).replace(/^Error: /, '')); }
  }

  return <div className="dictation-options">
    {(!section||section==='paste')&&<><h3>Portapapeles al pegar</h3>
    <div className="swift-group">
      <div className="form-row">
        <label htmlFor="dictation-clipboard">Después de pegar el dictado
          <span>Restaurar devuelve lo que habías copiado en formatos compatibles. Nunca pisa algo que copies después y no restaura contenido protegido por gestores de contraseñas.</span>
        </label>
        <WhisperaSelect id="dictation-clipboard" label="Después de pegar el dictado" value={options.restoreClipboard ? 'restore' : 'keep'}
          options={CLIPBOARD_MODE} disabled={windowsOnly && !status?.clipboardRestoreSupported}
          onChange={value => patch({ restoreClipboard: value === 'restore' })} />
      </div>
      {options.restoreClipboard && <div className="form-row">
        <label htmlFor="dictation-restore-delay">Espera antes de restaurar
          <span>Tiempo para que la aplicación lea el texto. Subilo si en escritorios remotos o máquinas virtuales aparece lo anterior.</span>
        </label>
        <WhisperaSelect id="dictation-restore-delay" label="Espera antes de restaurar" value={String(options.restoreDelayMs)}
          options={DELAY_OPTIONS.some(o => o.value === String(options.restoreDelayMs)) ? DELAY_OPTIONS : [...DELAY_OPTIONS, { value: String(options.restoreDelayMs), label: `${options.restoreDelayMs} ms` }]}
          onChange={value => patch({ restoreDelayMs: Number(value) })} />
      </div>}
      <div className="form-row">
        <label htmlFor="dictation-notify">Avisar si no se pudo pegar
          <span>La grabadora queda abierta con el motivo. El texto siempre queda copiado y en el historial.</span>
        </label>
        <SettingsSwitch id="dictation-notify" label="Avisar si no se pudo pegar" checked={options.notifyDeliveryFailure}
          onChange={notifyDeliveryFailure => patch({ notifyDeliveryFailure })} />
      </div>
      {(recovery !== null || status?.clipboardLast) && <div className="form-row">
        <label>Último portapapeles
          <span>{clipboardOutcome(status?.clipboardLast ?? null)}{status?.clipboardPartial ? ' Algunos formatos propios de la aplicación de origen no se pueden conservar.' : ''}</span>
        </label>
        {recovery !== null && <button type="button" className="local-model-action" data-variant="subtle" onClick={() => void recover()}>
          <RotateCcw size={14} />Recuperar anterior ({Math.max(1, Math.ceil(recovery / 60))} min)
        </button>}
      </div>}
      {windowsOnly && <p className="local-hint">La restauración del portapapeles, las reglas por aplicación, Dictar y enviar y Reemplazar la selección están disponibles en Windows.</p>}
    </div>

    </>}
    {(!section||section==='keys')&&<><h3>Atajos de dictado</h3>
    <div className="swift-group">
      {HOTKEYS.map(({ field, label, hint }) => <div className="form-row" key={field}>
        <label htmlFor={`dictation-${field}`}>{label}<span>{hint}</span></label>
        <div className="dictation-hotkey">
          <HotkeyInput id={`dictation-${field}`} value={options[field]} disabled={busy}
            onChange={value => { if (value !== options[field]) patch({ [field]: value } as Partial<Options>); }} />
          {options[field] && <button type="button" className="local-model-action" data-variant="ghost" aria-label={`Quitar el atajo ${label}`}
            disabled={busy} onClick={() => patch({ [field]: '' } as Partial<Options>)}><X size={14} /></button>}
        </div>
      </div>)}
      <div className="form-row">
        <label>Último dictado<span>Copialo a mano si un pegado no llegó a destino.</span></label>
        <button type="button" className="local-model-action" data-variant="subtle" disabled={!api.native} onClick={() => void copyLast()}>
          <ClipboardCopy size={14} />Copiar último dictado
        </button>
      </div>
    </div>

    </>}
    {(!section||section==='paste')&&<><h3>Pegado por modo</h3>
    <div className="swift-group">
      {MODES.map(({ mode, label }) => <div className="form-row" key={mode}>
        <label htmlFor={`dictation-mode-${mode}`}>{label}</label>
        <WhisperaSelect id={`dictation-mode-${mode}`} label={`Pegado: ${label}`} value={options.modes[mode]} options={MODE_OPTIONS}
          onChange={value => patch({ modes: { ...options.modes, [mode]: value } })} />
      </div>)}
    </div>

    </>}
    {(!section||section==='rules')&&<><h3>Terminales</h3>
    <div className="swift-group">
      <div className="form-row">
        <label htmlFor="dictation-terminal-keys">Teclas de pegado de cada terminal
          <span>Git Bash y PuTTY pegan con Shift + Insert; Alacritty y WezTerm con Ctrl + Shift + V. El resto sigue con Ctrl + V.</span>
        </label>
        <SettingsSwitch id="dictation-terminal-keys" label="Teclas de pegado de cada terminal" checked={options.terminalCompat}
          onChange={terminalCompat => patch({ terminalCompat })} />
      </div>
      <div className="form-row">
        <label htmlFor="dictation-terminal-send">Permitir Dictar y enviar en terminales
          <span>Enter ejecuta el comando dictado. Preferí habilitarlo solo en la regla de una terminal concreta.</span>
        </label>
        <SettingsSwitch id="dictation-terminal-send" label="Permitir Dictar y enviar en terminales" checked={options.allowSendInTerminals}
          onChange={allowSendInTerminals => patch({ allowSendInTerminals })} />
      </div>
    </div>

    <h3>Reglas por aplicación y sitio</h3>
    <div className="swift-group dictation-rules">
      <p className="local-hint">Una regla de sitio gana sobre la de su programa. El sitio se reconoce solo si el navegador expone la dirección de la página de forma accesible; si no, rige la regla del programa.</p>
      {options.rules.map(rule => <RuleEditor key={rule.id} rule={rule} disabled={busy}
        onCommit={next => patch({ rules: options.rules.map(item => item.id === rule.id ? next : item) })}
        onRemove={() => patch({ rules: options.rules.filter(item => item.id !== rule.id) })} />)}
      {drafts.map(rule => <RuleEditor key={rule.id} rule={rule} disabled={busy} onCommit={commitDraft}
        onRemove={() => setDrafts(list => list.filter(item => item.id !== rule.id))} />)}
      <div className="dictation-rule-actions">
        <button type="button" className="local-model-action" data-variant="subtle" disabled={busy || options.rules.length + drafts.length >= 100}
          onClick={() => setDrafts(list => [...list, newRule()])}><Plus size={14} />Agregar regla</button>
        {lastTarget && !hasRuleFor(lastTarget, lastSite) && <button type="button" className="local-model-action" data-variant="subtle" disabled={busy}
          onClick={() => patch({ rules: [...options.rules, newRule(lastSite ? '' : lastTarget, lastSite ?? '')] })}>
          <Plus size={14} />Regla para {lastSite ?? lastTarget}
        </button>}
      </div>
    </div>

    </>}
    {status?.last && <p className="local-hint dictation-last" role="status">Última entrega: {deliverySummary(status)}</p>}
    <p role="status" aria-live="polite" className="local-hint">{busy ? <><LoaderCircle size={12} className="update-spinner" /> Guardando…</> : notice}</p>
    {error && <p role="alert" className="dictation-problem">{error}</p>}
  </div>;
}
