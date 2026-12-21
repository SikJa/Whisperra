import { useRef, useState } from 'react';
import { Channel, invoke } from '@tauri-apps/api/core';
import { Button } from '../vendor/components/ui/button';
import { native } from './client';
import WhisperaSelect from './WhisperaSelect';
import { FileDropPrompt, FileFormats, NewFileButton, audioFormats, errorMessage, filename, pickMediaFile, useMediaDrop } from './file-tools';

const videoOutput = ['mp4', 'mov', 'mkv', 'webm'] as const;
const audioOutput = ['mp3', 'wav', 'flac', 'm4a', 'ogg'] as const;
type OutputFormat = typeof videoOutput[number] | typeof audioOutput[number];
type OutputFile = { filename: string; folder: string };
type Selection = { path: string; format: OutputFormat | '' };

type Conversion =
  | { phase: 'idle' }
  | { phase: 'ready'; selection: Selection; notice?: string }
  | { phase: 'choosing'; selection: Selection }
  | { phase: 'running'; selection: Selection; percent: number | null }
  | { phase: 'done'; output: OutputFile; jobId: string }
  | { phase: 'error'; selection: Selection; detail: string };

export default function FileConvert() {
  const [conversion, setConversion] = useState<Conversion>({ phase: 'idle' });
  const [browsing, setBrowsing] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [actionError, setActionError] = useState('');
  const active = useRef<string | null>(null);
  const cancelRequested = useRef(false);
  const dialogOpen = useRef(false);

  function selectFile(path: string) {
    if (active.current) return;
    setConversion({ phase: 'ready', selection: { path, format: '' } });
    setActionError('');
  }
  const { area, preview } = useMediaDrop(selectFile, setActionError,
    browsing || conversion.phase === 'choosing' || conversion.phase === 'running');

  async function browse() {
    if (dialogOpen.current || active.current) return;
    dialogOpen.current = true;
    setBrowsing(true);
    setActionError('');
    try {
      const path = await pickMediaFile('Elegir audio o video para convertir');
      if (path) selectFile(path);
    } catch (error) {
      setActionError('No se pudo abrir el selector. ' + errorMessage(error));
    } finally {
      dialogOpen.current = false;
      setBrowsing(false);
    }
  }

  async function convert(selection: Selection) {
    if (!native || !selection.format || active.current || dialogOpen.current) return;
    const jobId = crypto.randomUUID();
    active.current = jobId;
    cancelRequested.current = false;
    setActionError('');
    setConversion({ phase: 'choosing', selection });
    try {
      const onProgress = new Channel<{ percent: number | null }>(({ percent }) => {
        if (active.current === jobId) setConversion({ phase: 'running', selection, percent });
      });
      const output = await invoke<OutputFile | null>('convert_file', {
        jobId, path: selection.path, format: selection.format, onProgress,
      });
      setConversion(output ? { phase: 'done', output, jobId } : {
        phase: 'ready', selection, notice: cancelRequested.current ? 'Conversión cancelada.' : undefined,
      });
    } catch (error) {
      setConversion({ phase: 'error', selection, detail: errorMessage(error) });
    } finally {
      active.current = null;
      setCancelling(false);
    }
  }

  async function cancel() {
    const jobId = active.current;
    if (!jobId || cancelRequested.current) return;
    cancelRequested.current = true;
    setCancelling(true);
    try {
      await invoke('cancel_file_conversion', { jobId });
    } catch (error) {
      cancelRequested.current = false;
      setCancelling(false);
      setActionError('No se pudo cancelar. ' + errorMessage(error));
    }
  }

  function reset() {
    setConversion({ phase: 'idle' });
    setActionError('');
  }

  async function reveal(jobId: string) {
    setActionError('');
    try {
      await invoke('reveal_file_conversion', { jobId });
    } catch (error) {
      setActionError(errorMessage(error));
    }
  }

  return <div className="file-tool file-conversion">
    <section ref={area} className="file-tool-region" aria-label="Conversión de audio o video">
      <div className="file-tool-view t-panel-slide" data-open="true" key={conversion.phase}>
        {conversion.phase === 'idle' && <>
          <FileDropPrompt convert preview={preview} browsing={browsing} onBrowse={() => void browse()}/>
          <FileFormats/>
        </>}
        {conversion.phase === 'ready' && <div className="file-work-state">
          <div className="file-tool-heading">
            <h2>{filename(conversion.selection.path)}</h2>
            <NewFileButton onClick={reset}/>
          </div>
          <div className="file-format-field">
            <label htmlFor="convert-format">Formato de salida</label>
            <WhisperaSelect<OutputFormat> id="convert-format" label="Formato de salida" placeholder="Elegí un formato"
              value={conversion.selection.format||null} onChange={format=>setConversion({phase:'ready',selection:{...conversion.selection,format}})}
              groups={[
                ...(!audioFormats.includes(conversion.selection.path.split('.').pop()?.toLowerCase()??'')?
                  [{label:'Video',options:videoOutput.map(value=>({value,label:value.toUpperCase()}))}]:[]),
                {label:'Audio',options:audioOutput.map(value=>({value,label:value.toUpperCase()}))},
              ]}/>
          </div>
          {conversion.notice && <p className="file-tool-meta" role="status">{conversion.notice}</p>}
          <div className="file-tool-actions">
            <Button size="lg" disabled={!conversion.selection.format} onClick={() => void convert(conversion.selection)}>Elegir carpeta y convertir</Button>
          </div>
        </div>}
        {conversion.phase === 'choosing' && <div className="file-work-state" role="status">
          <h2>Elegí la carpeta de destino</h2>
          <p className="file-tool-meta">El original se conserva.</p>
        </div>}
        {conversion.phase === 'running' && <div className="file-work-state">
          <div role="status"><h2>{cancelling ? 'Cancelando conversión…' : 'Convirtiendo archivo'}</h2></div>
          <p className="file-tool-meta">{filename(conversion.selection.path)} → {conversion.selection.format.toUpperCase()}</p>
          <div className="file-percent">
            {conversion.percent === null
              ? <div className="file-progress" data-indeterminate role="progressbar" aria-label="Conversión en curso"><i/></div>
              : <><progress className="file-progress" value={conversion.percent} max={100} aria-label="Conversión en curso"/>
                <span aria-hidden="true">{conversion.percent}%</span></>}
          </div>
          <div className="file-tool-actions">
            <Button size="lg" variant="secondary" disabled={cancelling} onClick={() => void cancel()}>Cancelar</Button>
          </div>
        </div>}
        {conversion.phase === 'done' && <div className="file-work-state">
          <div className="file-tool-heading">
            <div><h2>Archivo convertido</h2><p className="file-tool-meta">{conversion.output.filename}</p></div>
            <NewFileButton onClick={reset}/>
          </div>
          <p className="file-destination" title={conversion.output.folder}>{conversion.output.folder}</p>
          <div className="file-tool-actions">
            <Button size="lg" onClick={() => void reveal(conversion.jobId)}>Abrir carpeta</Button>
          </div>
        </div>}
        {conversion.phase === 'error' && <div className="file-work-state">
          <div role="alert">
            <h2>No se pudo convertir</h2>
            <p className="file-tool-meta">{filename(conversion.selection.path)}</p>
            <p className="file-error">{conversion.detail}</p>
          </div>
          <div className="file-tool-actions">
            <Button size="lg" onClick={() => void convert(conversion.selection)}>Reintentar</Button>
            <Button size="lg" variant="ghost" onClick={() => setConversion({ phase: 'ready', selection: conversion.selection })}>Cambiar formato</Button>
            <NewFileButton onClick={reset}/>
          </div>
        </div>}
      </div>
    </section>
    {actionError && <p className="file-error" role="alert">{actionError}</p>}
  </div>;
}
