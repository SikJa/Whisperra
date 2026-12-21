import { useCallback, useEffect, useId, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { ArrowDownToLine, ArrowUpRight, AudioLines, Check, ChevronRight, CircleAlert, Copy, FileText, History, Pencil } from 'lucide-react';
import { Button } from '../vendor/components/ui/button';
import { native, saveTranscript, type Transcript } from './client';
import { FileDropPrompt, FileFormats, MediaFileIcon, NewFileButton, errorMessage, filename, mediaFileKind, pickMediaFile, useMediaDrop } from './file-tools';

const importIndexKey = 'whispera.fileImport.recent';
const dateFormat = new Intl.DateTimeFormat('es-AR', { dateStyle: 'short', timeStyle: 'short' });

type ImportedFile = { id: string; name: string };
type RecentFile = { item: Transcript; name: string };
type CompletedImport = { name: string; text: string; started: number; finished: number };
type Job =
  | { phase: 'idle' }
  | { phase: 'processing'; path: string; started: number }
  | { phase: 'error'; path: string; detail: string }
  | { phase: 'done'; result: CompletedImport };
type FileProgress = { stage: 'decoding' | 'transcribing' | 'fallback' | 'retrying' | 'joining'; part: number; total: number; provider: string; message: string };
type HistoryView = { recent: RecentFile[]; linked?: { result: CompletedImport; item: Transcript }; failed?: boolean };

function importErrorMessage(error: unknown) {
  const detail = errorMessage(error);
  if (detail === 'Termina la grabacion o transcripcion actual antes de importar') {
    return 'Terminá la grabación o transcripción en curso y volvé a intentar.';
  }
  if (detail === 'Configura la clave de Groq en Transcripcion') {
    return 'Configurá la clave de Groq en Transcripción y volvé a intentar.';
  }
  return detail;
}

function readImportIndex(): ImportedFile[] {
  try {
    const rows: unknown = JSON.parse(localStorage.getItem(importIndexKey) ?? '[]');
    if (Array.isArray(rows)) return rows.filter(row => typeof row?.id === 'string' && typeof row?.name === 'string');
  } catch { /* The result and native history are still available. */ }
  return [];
}

function ElapsedTime({ started }: { started: number }) {
  const [seconds, setSeconds] = useState(() => Math.max(0, Math.floor((Date.now() - started) / 1000)));
  useEffect(() => {
    let timer: ReturnType<typeof setInterval> | undefined;
    const tick = () => setSeconds(Math.max(0, Math.floor((Date.now() - started) / 1000)));
    const sync = () => {
      clearInterval(timer);
      if (document.hidden) return;
      tick();
      timer = setInterval(tick, 1000);
    };
    sync();
    document.addEventListener('visibilitychange', sync);
    return () => {
      clearInterval(timer);
      document.removeEventListener('visibilitychange', sync);
    };
  }, [started]);
  return <div className="file-clock">
    <span>Tiempo transcurrido</span>
    <time dateTime={'PT' + seconds + 'S'}>{String(Math.floor(seconds / 60)).padStart(2, '0')}:{String(seconds % 60).padStart(2, '0')}</time>
  </div>;
}

export default function FileImport({ onOpenHistory }: { onOpenHistory: (item?: Transcript) => void }) {
  const [job, setJob] = useState<Job>({ phase: 'idle' });
  const [draft, setDraft] = useState('');
  const [completed, setCompleted] = useState<CompletedImport>();
  const [history, setHistory] = useState<HistoryView>({ recent: [] });
  const [historyRefresh, setHistoryRefresh] = useState(0);
  const [browsing, setBrowsing] = useState(false);
  const [editing, setEditing] = useState(false);
  const [copiedText, setCopiedText] = useState<string>();
  const [saving, setSaving] = useState(false);
  const [actionError, setActionError] = useState('');
  const [saved, setSaved] = useState(false);
  const [progress, setProgress] = useState<FileProgress>();

  const resultTitle = useId();
  const editor = useRef<HTMLTextAreaElement>(null);
  const importIndex = useRef<ImportedFile[]>(undefined);
  const matchedImport = useRef<{ result: CompletedImport; id: string }>(undefined);
  const downloadUrl = useRef<string>(undefined);
  const busy = useRef(false);
  const dialogOpen = useRef(false);

  const transcribe = useCallback(async (path: string) => {
    if (busy.current || dialogOpen.current) return;
    busy.current = true;
    const started = Date.now();
    setJob({ phase: 'processing', path, started });
    setProgress(undefined);
    setActionError('');
    setEditing(false);
    setCopiedText(undefined);
    setSaved(false);
    try {
      const text = await invoke<string>('transcribe_file', { path });
      const result = { name: filename(path), text, started, finished: Date.now() };
      setDraft(text);
      setJob({ phase: 'done', result });
      setCompleted(result);
    } catch (error) {
      setJob({ phase: 'error', path, detail: importErrorMessage(error) });
    } finally {
      busy.current = false;
    }
  }, []);
  useEffect(() => {
    if (!native || job.phase !== 'processing') return;
    const off = listen<FileProgress>('file-transcribe-progress', event => setProgress(event.payload)).catch(() => undefined);
    return () => { void off.then(stop => stop?.()); };
  }, [job.phase]);
  const { area, preview } = useMediaDrop(transcribe, setActionError, job.phase === 'processing' || browsing || saving);

  useEffect(() => {
    if (!native) return;
    const index = importIndex.current ??= readImportIndex();
    if (!completed && !index.length) return;
    let active = true;
    void invoke<Transcript[]>('read_history').then(items => {
      if (!active) return;
      // The import command returns text. Only link a unique match written during this job.
      const known = new Map(index.map(file => [file.id, file.name]));
      const previousMatch = matchedImport.current?.result === completed ? matchedImport.current : undefined;
      const matches = completed ? items.filter(item => {
        if (previousMatch) return item.id === previousMatch.id;
        if (known.has(item.id) || item.text !== completed.text) return false;
        const time = Date.parse(item.timestamp);
        return time >= completed.started && time <= completed.finished;
      }) : [];
      const item = matches.length === 1 ? matches[0] : undefined;
      if (item && completed && !known.has(item.id)) {
        matchedImport.current = { result: completed, id: item.id };
        known.set(item.id, completed.name);
        importIndex.current = [{ id: item.id, name: completed.name }, ...index].slice(0, 30);
        try { localStorage.setItem(importIndexKey, JSON.stringify(importIndex.current)); }
        catch { /* The file stays linked for this session. */ }
      }
      setHistory({
        recent: items.filter(row => known.has(row.id)).slice(0, 4).map(row => ({ item: row, name: known.get(row.id)! })),
        linked: item && completed ? { result: completed, item } : undefined,
      });
    }).catch(() => { if (active) setHistory(view => ({ ...view, failed: true })); });
    return () => { active = false; };
  }, [completed, historyRefresh]);

  useEffect(() => () => {
    if (downloadUrl.current) URL.revokeObjectURL(downloadUrl.current);
    downloadUrl.current = undefined;
  }, []);
  useEffect(() => { if (editing) editor.current?.focus(); }, [editing]);

  async function browse() {
    if (busy.current || dialogOpen.current) return;
    dialogOpen.current = true;
    setBrowsing(true);
    setActionError('');
    let path: string | null = null;
    try {
      path = await pickMediaFile('Elegir audio o video para transcribir');
    } catch (error) {
      setActionError('No se pudo abrir el selector. ' + errorMessage(error));
    } finally {
      dialogOpen.current = false;
      setBrowsing(false);
    }
    if (path) void transcribe(path);
  }

  async function copy() {
    const text = draft;
    setActionError('');
    try {
      await invoke('copy_text', { text });
      setCopiedText(text);
    } catch (error) {
      setActionError('No se pudo copiar el texto. ' + errorMessage(error));
    }
  }

  function exportText(name: string) {
    if (downloadUrl.current) URL.revokeObjectURL(downloadUrl.current);
    const url = URL.createObjectURL(new Blob([draft], { type: 'text/plain;charset=utf-8' }));
    downloadUrl.current = url;
    const link = document.createElement('a');
    link.href = url;
    link.download = (name.replace(/\.[^.]+$/, '') || 'Transcripción') + '.txt';
    link.click();
  }

  const linked = job.phase === 'done' && history.linked?.result === job.result ? history.linked.item : undefined;
  async function save() {
    if (!linked || busy.current) return;
    busy.current = true;
    setSaving(true);
    setActionError('');
    try {
      await saveTranscript(linked.id, draft);
      const updated = { ...linked, text: draft };
      setHistory(view => ({
        ...view,
        linked: view.linked?.item.id === updated.id ? { ...view.linked, item: updated } : view.linked,
        recent: view.recent.map(row => row.item.id === updated.id ? { ...row, item: updated } : row),
      }));
      setSaved(true);
    } catch (error) {
      setActionError('No se pudieron guardar los cambios. ' + errorMessage(error));
    } finally {
      busy.current = false;
      setSaving(false);
    }
  }

  const copied = copiedText === draft;
  const sourceKind = job.phase === 'processing' ? mediaFileKind(job.path) : undefined;
  return <div className="file-tool file-transcription">
    <section ref={area} className="file-tool-region" aria-label="Importación de audio o video">
      <div className="file-tool-view t-panel-slide" data-open="true" key={job.phase}>
        {job.phase === 'idle' && <>
          <FileDropPrompt preview={preview} browsing={browsing} onBrowse={() => void browse()}/>
          <FileFormats/>
        </>}
        {job.phase === 'processing' && <div className="file-work-state">
          <div className="file-tool-heading file-job-heading">
            <div className="file-heading-label" role="status"><AudioLines size={22} aria-hidden="true"/><h2>Transcribiendo archivo</h2></div>
            <ElapsedTime started={job.started}/>
          </div>
          <div className="file-source">
            <MediaFileIcon name={job.path} size={21}/>
            <div>
              <strong>{filename(job.path)}</strong>
              <p className="file-tool-meta">{sourceKind ? 'Archivo de ' + sourceKind : 'Archivo multimedia'}</p>
            </div>
            <div className="file-transcribe-wave" role="progressbar" aria-label="Transcripción en curso">
              <i/><i/><i/><i/><i/>
            </div>
          </div>
          {progress && progress.total > 1 && <progress className="file-progress" max={progress.total}
            value={progress.stage === 'joining' ? progress.total : Math.max(0, progress.part - 1)}
            aria-label={`Parte ${progress.part} de ${progress.total}`}/>}
          <p className="file-job-note" aria-live="polite" data-stage={progress?.stage}>
            {progress?.message ?? 'El tiempo depende de la duración del archivo.'}
            {progress?.stage === 'fallback' && ' El motor elegido no pudo con esta parte; sigue otro sin que hagas nada.'}
          </p>
        </div>}
        {job.phase === 'error' && <div className="file-work-state">
          <div role="alert">
            <div className="file-heading-label"><CircleAlert size={21} aria-hidden="true"/><h2>No se pudo transcribir</h2></div>
            <p className="file-error">{job.detail}</p>
          </div>
          <div className="file-source">
            <MediaFileIcon name={job.path} size={21}/>
            <strong>{filename(job.path)}</strong>
          </div>
          <div className="file-tool-actions">
            <Button size="lg" disabled={browsing} onClick={() => void transcribe(job.path)}>Reintentar</Button>
            <Button size="lg" variant="secondary" disabled={browsing} onClick={() => void browse()}>Elegir archivo</Button>
          </div>
        </div>}
        {job.phase === 'done' && <article className="file-transcript" aria-labelledby={resultTitle}>
          <div className="file-tool-heading">
            <div className="file-heading-label">
              <FileText size={22} aria-hidden="true"/>
              <div><h2 id={resultTitle}>Transcripción lista</h2><p className="file-tool-meta">{job.result.name}</p></div>
            </div>
            <NewFileButton disabled={saving} onClick={() => { setJob({ phase: 'idle' }); setActionError(''); setEditing(false); }}/>
          </div>
          {editing
            ? <textarea className="file-transcript-text" ref={editor} aria-label="Editar transcripción importada" value={draft}
              onChange={event => { setDraft(event.target.value); setCopiedText(undefined); setSaved(false); }}/>
            : <div className="file-transcript-text" role="region" aria-label="Texto transcripto" tabIndex={0}>
              {draft || 'No se detectó texto en el archivo.'}
            </div>}
          <div className="file-tool-actions">
            <Button className="file-copy" size="lg"
              disabled={!draft.trim()} onClick={() => void copy()} aria-label={copied ? 'Copiado' : 'Copiar'} data-copied={copied}>
              <span className="t-icon-swap" data-state={copied ? 'b' : 'a'} aria-hidden="true">
                <span className="t-icon" data-icon="a"><Copy size={15}/>Copiar</span>
                <span className="t-icon" data-icon="b"><Check size={15}/>Copiado</span>
              </span>
            </Button>
            <span className="sr-only" role="status">{copied ? 'Texto copiado' : ''}</span>
            <Button size="lg" variant="secondary" onClick={() => setEditing(value => !value)}>
              <Pencil data-icon="inline-start"/>{editing ? 'Cerrar editor' : 'Editar'}
            </Button>
            <Button size="lg" variant="secondary" disabled={!draft.trim()} onClick={() => exportText(job.result.name)}>
              <ArrowDownToLine data-icon="inline-start"/>Exportar TXT
            </Button>
            {linked && (draft !== linked.text || saved) && <Button size="lg" variant="secondary"
              disabled={saving || !draft.trim() || draft === linked.text} onClick={() => void save()} aria-live="polite">
              {saving ? 'Guardando…' : saved ? 'Guardado' : 'Guardar cambios'}
            </Button>}
          </div>
          <div className="file-result-footer">
            <span><Check size={15} aria-hidden="true"/>Guardada en Historial</span>
            <Button variant="ghost" disabled={saving} onClick={() => onOpenHistory(linked)}>
              {linked ? 'Abrir transcripción' : 'Ver historial'}<ArrowUpRight data-icon="inline-end"/>
            </Button>
          </div>
        </article>}
      </div>
    </section>
    {actionError && <p className="file-error" role="alert">{actionError}</p>}
    <section className="file-recent" aria-labelledby="file-recent-title">
      <div className="file-recent-heading">
        <h2 id="file-recent-title">Archivos recientes</h2>
        <Button variant="ghost" onClick={() => onOpenHistory()}>Ver historial<ArrowUpRight data-icon="inline-end"/></Button>
      </div>
      {history.recent.length > 0 ? <ul>
        {history.recent.map(({ item, name }) => <li className="file-recent-entry t-panel-slide" data-open="true" key={item.id}>
          <button type="button" className="file-recent-row" onClick={() => onOpenHistory(item)}>
            <MediaFileIcon name={name}/>
            <span className="file-recent-label"><strong>{name}</strong><span>{item.text}</span></span>
            <time dateTime={item.timestamp}>{dateFormat.format(new Date(item.timestamp))}</time>
            <ChevronRight size={14} aria-hidden="true"/>
          </button>
        </li>)}
      </ul> : <div className="file-recent-empty">
        <History size={17} aria-hidden="true"/>
        <div>
          <strong>{history.failed ? 'No se pudieron cargar los archivos recientes' : 'Todavía no hay archivos recientes'}</strong>
          <p>{history.failed ? 'Podés volver a consultar el historial.' : 'Los archivos que transcribas acá aparecerán en esta lista.'}</p>
        </div>
        {history.failed && <Button variant="secondary" onClick={() => setHistoryRefresh(value => value + 1)}>Volver a cargar</Button>}
      </div>}
    </section>
  </div>;
}
