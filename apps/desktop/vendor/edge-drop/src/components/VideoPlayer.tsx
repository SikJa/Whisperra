import { memo, useEffect, useRef, useState } from 'react'
import { Play, Pause, Volume2, VolumeX } from 'lucide-react'
import '../styles/video-player.css'

const timestamp = (seconds: number) => `${Math.floor(seconds / 60)}:${Math.floor(seconds % 60).toString().padStart(2, '0')}`

/**
 * Playback position is painted straight into the DOM from a rAF loop, so the
 * scrubber moves every frame without re-rendering React (or the flyout) on
 * each timeupdate. React state only changes on play/pause/mute/duration.
 */
function VideoPlayer({ src }: { src: string }) {
  const ref = useRef<HTMLVideoElement>(null)
  const rangeRef = useRef<HTMLInputElement>(null)
  const clockRef = useRef<HTMLOutputElement>(null)
  const scrubbing = useRef(false)
  const [playing, setPlaying] = useState(false)
  const [duration, setDuration] = useState(0)
  const [muted, setMuted] = useState(false)
  const [error, setError] = useState('')

  const paint = (time: number) => {
    const total = ref.current?.duration
    const length = Number.isFinite(total) ? (total as number) : 0
    if (rangeRef.current && !scrubbing.current) rangeRef.current.value = String(Math.min(time, length))
    if (clockRef.current) clockRef.current.textContent = `${timestamp(time)} / ${timestamp(length)}`
  }

  useEffect(() => { paint(0) }, [])

  useEffect(() => {
    if (!playing) return
    let frame = 0
    const tick = () => {
      if (ref.current) paint(ref.current.currentTime)
      frame = requestAnimationFrame(tick)
    }
    frame = requestAnimationFrame(tick)
    return () => cancelAnimationFrame(frame)
  }, [playing])

  const toggle = async () => {
    const video = ref.current
    if (!video) return
    if (!video.paused) video.pause()
    else try { await video.play(); setError('') } catch { setError('No se pudo reproducir este video.') }
  }
  const seek = (value: number) => {
    if (!ref.current) return
    ref.current.currentTime = value
    scrubbing.current = false
    paint(value)
  }

  return <div className="library-video-player">
    <video ref={ref} src={src} preload="metadata" playsInline
      onLoadedMetadata={e => { const d = e.currentTarget.duration; setDuration(Number.isFinite(d) ? d : 0); paint(0) }}
      onSeeked={e => paint(e.currentTarget.currentTime)}
      onPlay={() => setPlaying(true)} onPause={e => { setPlaying(false); paint(e.currentTarget.currentTime) }} onEnded={() => setPlaying(false)}
      onError={() => setError('No se puede reproducir este formato. Abrilo desde su carpeta.')}
      onVolumeChange={e => setMuted(e.currentTarget.muted)} />
    <div className="library-video-controls">
      <button type="button" aria-label={playing ? 'Pausar video' : 'Reproducir video'} title={playing ? 'Pausar video' : 'Reproducir video'} onClick={() => void toggle()}>{playing ? <Pause size={16}/> : <Play size={16}/>}</button>
      <output ref={clockRef} aria-live="off" />
      <input ref={rangeRef} type="range" aria-label="Posicion del video" min={0} max={duration || 1} step={0.05} defaultValue={0} disabled={!duration}
        onPointerDown={() => { scrubbing.current = true }}
        onPointerUp={e => seek(Number(e.currentTarget.value))}
        onKeyUp={e => seek(Number(e.currentTarget.value))}
        onChange={e => {
          const value = Number(e.target.value)
          if (ref.current) ref.current.currentTime = value
          if (clockRef.current) clockRef.current.textContent = `${timestamp(value)} / ${timestamp(duration)}`
        }}/>
      <button type="button" aria-label={muted ? 'Activar sonido' : 'Silenciar video'} title={muted ? 'Activar sonido' : 'Silenciar video'} onClick={() => { if (ref.current) ref.current.muted = !ref.current.muted }}>{muted ? <VolumeX size={16}/> : <Volume2 size={16}/>}</button>
    </div>
    {error && <p role="alert">{error}</p>}
  </div>
}

export default memo(VideoPlayer)
