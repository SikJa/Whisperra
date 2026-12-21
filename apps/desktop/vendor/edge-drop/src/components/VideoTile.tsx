import { useEffect, useState } from 'react';
import { Play, Film } from 'lucide-react';
import '../styles/media-tools.css';

const pending = new Map<string, Promise<any>>();
// Resolved posters render synchronously on remount (tab switches) instead of flashing a placeholder.
const resolved = new Map<string, any>();
export function VideoTile({ path }: { path: string }) {
  const [metadata, setMetadata] = useState<any>(() => resolved.get(path));
  const native = (window as any).__TAURI_INTERNALS__;
  useEffect(() => {
    let active = true;
    if (native) {
      const known = resolved.get(path);
      if (known) { setMetadata(known); return; }
      if (!pending.has(path)) pending.set(path, native.invoke('library_media_info', { path }).catch(() => null).finally(() => pending.delete(path)));
      pending.get(path)!.then(value => {
        if (!value) return;
        const next = { ...value, poster: native.convertFileSrc(value.previewPath, 'asset') };
        resolved.set(path, next);
        if (resolved.size > 64) resolved.delete(resolved.keys().next().value!);
        if (active) setMetadata(next);
      });
    }
    return () => { active = false; };
  }, [path]);
  const seconds = Math.floor(metadata?.duration || 0);
  return <div className="wh-video-tile">
    {metadata?.poster ? <img src={metadata.poster} alt="" draggable={false}/> : native ? <Film className="wh-video-placeholder" size={28}/> : <video src={(window as any).__previewFiles?.[path]} muted preload="metadata" onLoadedMetadata={e => setMetadata({duration:e.currentTarget.duration})}/>}
    <span className="wh-video-play"><Play size={17} fill="currentColor"/></span>
    {metadata?.duration != null && <span className="wh-video-time">{Math.floor(seconds / 60)}:{String(seconds % 60).padStart(2,'0')}</span>}
  </div>;
}
