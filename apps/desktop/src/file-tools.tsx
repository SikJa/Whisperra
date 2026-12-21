import FilePreview from './settings/sections/FilePreview';
import { useEffect, useEffectEvent, useRef, useState } from 'react';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { open } from '@tauri-apps/plugin-dialog';
import { AudioLines, File, FileAudio, FileVideo, Film, FolderOpen, Plus } from 'lucide-react';
import { Button } from '../vendor/components/ui/button';
import { native } from './client';
import './file-import.css';

export const audioFormats = ['wav', 'mp3', 'm4a', 'ogg', 'opus', 'flac', 'aac', 'wma', 'mpga'];
export const videoFormats = ['mp4', 'mkv', 'mov', 'avi', 'webm', 'mpeg', 'mpg'];
export const filename = (path: string) => path.split(/[\\/]/).pop() || path;
export const errorMessage = (error: unknown) => error instanceof Error ? error.message : String(error);

export function mediaFileKind(name: string) {
  const extension = /\.([^.]+)$/.exec(filename(name))?.[1].toLowerCase() ?? '';
  return audioFormats.includes(extension) ? 'audio' : videoFormats.includes(extension) ? 'video' : undefined;
}

export function MediaFileIcon({ name, size = 19 }: { name: string; size?: number }) {
  const kind = mediaFileKind(name);
  const Icon = kind === 'audio' ? FileAudio : kind === 'video' ? FileVideo : File;
  return <Icon size={size} aria-hidden="true"/>;
}

export async function pickMediaFile(title: string) {
  return open({ title, multiple: false, filters: [{ name: 'Audio y video', extensions: [...audioFormats, ...videoFormats] }] });
}

export function useMediaDrop(onFile: (path: string) => void, onError: (error: string) => void, disabled: boolean) {
  const area = useRef<HTMLElement>(null);
  const paths = useRef<readonly string[]>([]);
  const [preview, setPreview] = useState<readonly string[]>([]);
  const dropped = useEffectEvent((files: readonly string[]) => {
    if (disabled) return;
    if (files.length === 1) onFile(files[0]);
    if (files.length > 1) onError('Elegí o arrastrá un archivo por vez.');
  });
  const failed = useEffectEvent((error: unknown) => onError(errorMessage(error)));
  const enabled = useEffectEvent(() => !disabled);

  useEffect(() => {
    if (!native) return;
    let active = true;
    let unlisten: (() => void) | undefined;
    const clear = () => { paths.current = []; setPreview(paths.current); };
    clear();
    void getCurrentWindow().onDragDropEvent(({ payload }) => {
      if (!active) return;
      if (payload.type === 'leave' || !enabled()) { clear(); return; }
      if (payload.type === 'enter') paths.current = payload.paths;
      const bounds = area.current?.getBoundingClientRect();
      const x = payload.position.x / window.devicePixelRatio;
      const y = payload.position.y / window.devicePixelRatio;
      const inside = !!bounds && x >= bounds.left && x <= bounds.right && y >= bounds.top && y <= bounds.bottom;
      if (payload.type === 'drop') {
        clear();
        if (inside) dropped(payload.paths);
      } else {
        setPreview(current => inside ? paths.current : current.length ? [] : current);
      }
    }).then(remove => {
      if (active) unlisten = remove;
      else remove();
    }).catch(error => { if (active) failed(error); });
    return () => { active = false; unlisten?.(); };
  }, []);

  return { area, preview };
}

export function FileDropPrompt({ preview, browsing, onBrowse, convert=false }: {
  convert?:boolean;
  preview: readonly string[]; browsing: boolean; onBrowse: () => void;
}) {
  if(!native&&location.pathname.endsWith('/ajustes.html'))return <FilePreview convert={convert}/>;
  const dragging = preview.length > 0;
  const multiple = preview.length > 1;
  const draggedName = preview.length === 1 ? filename(preview[0]) : undefined;
  const heading = multiple ? 'Un archivo por vez' : dragging ? 'Soltá el archivo acá' : 'Arrastrá un archivo acá';

  return <div className="file-drop" data-dragging={dragging} data-invalid-drop={multiple}>
    <div className="file-drop-copy">
      <div className="file-drop-message t-panel-slide" data-open="true" key={heading}>
        <h2>{heading}</h2>
        <p title={draggedName}>{multiple ? 'Volvé a arrastrar un solo archivo.' : draggedName ?? 'Audio o video, un archivo por vez.'}</p>
      </div>
      <Button size="lg" disabled={!native || browsing} onClick={onBrowse}>
        <FolderOpen data-icon="inline-start"/>{browsing ? 'Abriendo…' : 'Elegir archivo'}
      </Button>
      {!native && <p>Disponible en la aplicación de escritorio.</p>}
    </div>
    <div className="file-drop-art" aria-hidden="true">
      <img className="file-drop-folder" src="/indicators/folder.png" alt="" width="256" height="256"/>
      <div className="file-drop-ticket">
        <img src="/cristal/64x64.png" alt="" width="30" height="30"/>
        <span>{draggedName ? <MediaFileIcon name={draggedName}/> : <><AudioLines size={17}/><Film size={16}/></>}</span>
      </div>
    </div>
  </div>;
}

export function FileFormats() {
  return <div className="file-formats" role="group" aria-label="Formatos compatibles">
    <div><span><AudioLines size={15} aria-hidden="true"/>Audio</span><p>{audioFormats.join(', ').toUpperCase()}</p></div>
    <div><span><Film size={15} aria-hidden="true"/>Video</span><p>{videoFormats.join(', ').toUpperCase()}</p></div>
  </div>;
}

export function NewFileButton({ disabled, onClick }: { disabled?: boolean; onClick: () => void }) {
  return <Button size="icon" variant="secondary" disabled={disabled} onClick={onClick} aria-label="Otro archivo" title="Otro archivo">
    <Plus/>
  </Button>;
}
