import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Cpu, HardDrive, LoaderCircle, Trash2 } from 'lucide-react';
import * as api from './client';
import type { CleanSummary, MemoryStats, Settings, StorageUsage } from './client';
import { SettingsSwitch } from './ResourceControls';
import WhisperaSelect from './WhisperaSelect';
import MacPermissions from './MacPermissions';
import DictationOptions from './dictation-options/DictationOptions';
import { isMac, systemName } from './platform';

const formatBytes = (bytes: number) => {
  if (bytes >= 1_073_741_824) return `${(bytes / 1_073_741_824).toFixed(2)} GB`;
  if (bytes >= 1_048_576) return `${(bytes / 1_048_576).toFixed(1)} MB`;
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${bytes} B`;
};

const AUDIO_RETENTION_OPTIONS = [
  { value: '1', label: '1 hora' },
  { value: '24', label: '24 horas' },
  { value: '48', label: '48 horas' },
  { value: '168', label: '7 días' },
  { value: '0', label: 'Nunca borrar' },
] as const;

const TEXT_RETENTION_OPTIONS = [
  { value: '7', label: '7 días' },
  { value: '30', label: '30 días' },
  { value: '90', label: '90 días' },
  { value: '365', label: '1 año' },
  { value: '0', label: 'Conservar siempre' },
] as const;

const QUOTA_OPTIONS = [
  { value: '512', label: '512 MB' },
  { value: '1024', label: '1 GB' },
  { value: '2048', label: '2 GB' },
  { value: '5120', label: '5 GB' },
  { value: '10240', label: '10 GB' },
  { value: '0', label: 'Sin límite' },
] as const;

// Human names for the native windows that keep a WebView2 renderer alive.
const WINDOW_NAMES:Record<string,string>={main:'Ajustes',recorder:'Grabadora',library:'Portapapeles','screen-tools':'Barra de grabación','screen-hud':'Controles de grabación','screen-ink':'Lienzo de dibujo',tray:'Menú de la bandeja'};
function windowNames(labels:string[]){
  const names=labels.map(label=>WINDOW_NAMES[label]??(label.startsWith('screen-select')?'Marco de captura':label));
  return [...new Set(names)].join(', ');
}

export default function ApplicationSettings({
  section,
  settings,
  patch,
}: {
  section?:number;
  settings?: Settings;
  patch?: (change: Partial<Settings>) => void;
}) {
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [saved, setSaved] = useState(false);
  const [reload, setReload] = useState(0);

  const [mem, setMem] = useState<MemoryStats | null>(null);
  const [releasingMem, setReleasingMem] = useState(false);

  const [usage, setUsage] = useState<StorageUsage | null>(null);
  const [cleaning, setCleaning] = useState(false);
  const [cleanMsg, setCleanMsg] = useState('');

  useEffect(() => {
    if (!api.native) return;
    let alive = true;
    void invoke<boolean>('startup_enabled').then(value => {
      if (alive) { setEnabled(value); setError(''); }
    }).catch(reason => { if (alive) setError(`No se pudo consultar el inicio automático. ${String(reason)}`); });
    return () => { alive = false; };
  }, [reload]);

  useEffect(() => {
    if (!api.native) return;
    let alive = true;
    void api.memoryStats().then(next => { if (alive && next) setMem(next); }).catch(() => {});
    void api.storageUsage().then(next => { if (alive && next) setUsage(next); }).catch(() => {});
    return () => { alive = false; };
  }, []);

  async function change(value: boolean) {
    if (busy || enabled === null) return;
    setBusy(true); setError(''); setSaved(false);
    try { setEnabled(await invoke<boolean>('set_startup', { enabled: value })); setSaved(true); }
    catch (reason) {
      setError(`No se pudo guardar el inicio automático. ${String(reason)}`);
      try { setEnabled(await invoke<boolean>('startup_enabled')); } catch { setEnabled(null); }
    } finally { setBusy(false); }
  }

  async function releaseMemory() {
    if (!api.native || releasingMem) return;
    setReleasingMem(true);
    try {
      const next = await api.memoryReleaseIdle();
      if (next) setMem(next);
    } finally {
      setReleasingMem(false);
    }
  }

  async function cleanNow() {
    if (!api.native || cleaning) return;
    setCleaning(true);
    setCleanMsg('');
    try {
      const res: CleanSummary | null = await api.storageCleanNow();
      if (res) {
        const total =
          res.recordingsRemoved +
          res.historyRemoved +
          res.screenRemoved +
          res.sharedRemoved +
          res.tempRemoved +
          res.orphansRemoved;
        setCleanMsg(
          total > 0
            ? `Limpieza completada: ${formatBytes(res.freedBytes)} liberados (${total} elementos).`
            : 'Todo estaba al día; no había archivos vencidos ni temporales sobrantes.'
        );
      }
      const nextUsage = await api.storageUsage();
      if (nextUsage) setUsage(nextUsage);
    } catch (e) {
      setCleanMsg(String(e));
    } finally {
      setCleaning(false);
    }
  }

  return <>
    {(section===undefined||section===0)&&<>
    <h3>Inicio de la aplicación</h3>
    <div className="swift-group">
      <div className="form-row">
        <label htmlFor="app-startup">Iniciar Whispera al encender la computadora
          <span>{isMac ? 'Se abre en la barra de menús, listo para usar tus atajos.' : 'Se abre oculto en la bandeja, listo para usar tus atajos.'}</span>
        </label>
        <SettingsSwitch id="app-startup" label="Iniciar Whispera al encender la computadora" checked={enabled === true}
          disabled={!api.native || enabled === null || busy} onChange={value => void change(value)} />
      </div>
    </div>
    <p role="status" aria-live="polite">{!api.native ? 'Esta opción está disponible en la aplicación instalada.' : busy ? 'Guardando…' : saved && section===undefined ? 'Guardado automáticamente.' : enabled === null && !error ? `Consultando ${systemName}…` : ''}</p>
    {error && <div role="alert"><p>{error}</p><button disabled={busy} onClick={() => { setError(''); setReload(value => value + 1); }}>Volver a consultar</button></div>}

    </>}
    {settings && patch && <>
      {(section===undefined||section===0)&&<>
      <h3>Rendimiento y memoria RAM</h3>
      <div className="swift-group">
        <div className="form-row">
          <label htmlFor="app-low-ram">
            Modo liviano (bajo consumo de RAM)
            <span>Desactiva precalentamientos, destruye ventanas inactivas más rápido y libera modelos locales tras 45 s.</span>
          </label>
          <SettingsSwitch
            id="app-low-ram"
            label="Modo liviano (bajo consumo de RAM)"
            checked={Boolean(settings.lowMemoryMode)}
            onChange={checked => patch({ lowMemoryMode: checked })}
          />
        </div>
        {mem && (
          <div className="form-row">
            <label>
              <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6, color: 'var(--app-ink)' }}>
                <Cpu size={14} />Whispera ocupa {mem.privateMb.toFixed(0)} MB de RAM
              </span>
              <span>
                Núcleo {mem.rustMb.toFixed(0)} MB · Interfaz (WebView2) {mem.webviewMb.toFixed(0)} MB · {mem.processCount} procesos
                {mem.openWindows.length ? ` · Abierto: ${windowNames(mem.openWindows)}` : ''}
              </span>
              <span>
                Sistema: {(mem.systemAvailableMb / 1024).toFixed(1)} GB libres de {(mem.systemTotalMb / 1024).toFixed(1)} GB
                {mem.lowMemory ? ' · Presión de RAM detectada' : ''}
              </span>
            </label>
            <button
              type="button"
              className="local-model-action"
              data-variant="subtle"
              disabled={!api.native || releasingMem}
              onClick={() => void releaseMemory()}
            >
              {releasingMem ? <LoaderCircle size={14} className="update-spinner" /> : <Trash2 size={14} />}
              Liberar RAM inactiva
            </button>
          </div>
        )}
      </div>

      </>}
      {(section===undefined||section===1)&&<>
      <h3>Almacenamiento y limpieza automática</h3>
      <div className="swift-group">
        <div className="form-row">
          <label htmlFor="retention-audio">
            Audios crudos de dictado
            <span>Borra los archivos pesados de audio sin eliminar el texto de tu historial.</span>
          </label>
          <WhisperaSelect
            id="retention-audio"
            label="Audios crudos de dictado"
            value={String(settings.dictationAudioRetentionHours ?? 48)}
            onChange={v => patch({ dictationAudioRetentionHours: Number(v) })}
            options={AUDIO_RETENTION_OPTIONS}
          />
        </div>
        <div className="form-row">
          <label htmlFor="retention-text">
            Texto del historial de dictados
            <span>El texto ocupa muy poco espacio y se conserva por separado del audio.</span>
          </label>
          <WhisperaSelect
            id="retention-text"
            label="Texto del historial de dictados"
            value={String(settings.dictationTextRetentionDays ?? 30)}
            onChange={v => patch({ dictationTextRetentionDays: Number(v) })}
            options={TEXT_RETENTION_OPTIONS}
          />
        </div>
        <div className="form-row">
          <label htmlFor="storage-quota">
            Tope máximo en disco
            <span>Si audios, videos y Compartir superan este límite, borra primero lo más viejo (nunca fijados).</span>
          </label>
          <WhisperaSelect
            id="storage-quota"
            label="Tope máximo en disco"
            value={String(settings.storageQuotaMb ?? 2048)}
            onChange={v => patch({ storageQuotaMb: Number(v) })}
            options={QUOTA_OPTIONS}
          />
        </div>
        <div className="form-row">
          <label>
            <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6, color: 'var(--app-ink)' }}>
              <HardDrive size={14} />Espacio ocupado {usage ? `(${formatBytes(usage.totalBytes)})` : ''}
            </span>
            <span>
              {usage
                ? `Audios ${formatBytes(usage.recordingsBytes)} · Videos ${formatBytes(usage.screenRecordingsBytes)} · Compartir ${formatBytes(usage.sharedBytes)} · Portapapeles ${formatBytes(usage.libraryBytes)} · Modelos ${formatBytes(usage.modelsBytes)} · Temp ${formatBytes(usage.tempBytes)}`
                : 'Incluye audios, videos, Compartir, portapapeles, modelos y temporales.'}
            </span>
          </label>
          <button
            type="button"
            className="local-model-action"
            data-variant="subtle"
            disabled={!api.native || cleaning}
            onClick={() => void cleanNow()}
          >
            {cleaning ? <LoaderCircle size={14} className="update-spinner" /> : <Trash2 size={14} />}
            Limpiar espacio ahora
          </button>
        </div>
      </div>
      {cleanMsg && <p role="status" className="local-hint" style={{ marginTop: 8 }}>{cleanMsg}</p>}
      </>}
    </>}
    {section===undefined?<DictationOptions/>:section>=2?<DictationOptions section={section===2?'paste':'rules'}/>:null}
    {(section===undefined||section===0)&&<MacPermissions/>}
  </>;
}
