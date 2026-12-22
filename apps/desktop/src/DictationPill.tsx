import { useEffect, useRef, useState, type CSSProperties, type MouseEvent, type ReactNode } from 'react';
import { Pause, Play, Square, Volume2, VolumeX } from 'lucide-react';
import { alignCanvas, AutoLevel, HEIGHT, MAX_WIDTH, MIN_WIDTH, Motion, PillRenderer, previewLine, removedPrefix } from './dictation-pill-gl';
import './dictation-pill.css';

type Props = {
  /** Take id: the words held for "processing" never cross into the next take. */
  session: string;
  phase: string;
  text: string;
  level: number;
  time: string;
  muted: boolean;
  busy: boolean;
  /** Error notice drawn under the pill (RecorderNotice). */
  notice: ReactNode;
  /** Recorder content scale (settings.recorderScale); the pill is drawn at 1:1 at the default 0.85. */
  scale: number;
  /** Accent colour (settings.artworkColors.pill); '' keeps the original red. */
  accent: string;
  onDrag: (event: MouseEvent) => void;
  onAction: (action: 'pause' | 'mute' | 'stop') => void;
};

/** Room around the pill inside the canvas, for antialiasing. */
const MARGIN = 4;
const CANVAS_W = MAX_WIDTH + MARGIN * 2;
const CANVAS_H = HEIGHT + MARGIN * 2;
/** The Windows hit region moves in steps, ahead of the pill, so it never clips the caps. */
const REGION_STEP = 24;

function regionFor(width: number) {
  return Math.min(MAX_WIDTH, Math.ceil(width / REGION_STEP) * REGION_STEP);
}

export default function DictationPill({ session, phase, text, level, time, muted, busy, notice, scale, accent, onDrag, onAction }: Props) {
  const paused = phase === 'paused';
  const processing = phase === 'processing';
  const canvas = useRef<HTMLCanvasElement>(null);
  const [fallback, setFallback] = useState(false);
  const [region, setRegion] = useState(regionFor(MIN_WIDTH));
  const [hover, setHover] = useState(false);
  const [focus, setFocus] = useState(false);
  const controls = (phase === 'recording' || paused) && (hover || focus);

  // Processing starts with an empty `text` in Rust: keep the last words on the
  // pill while it transcribes, as the original does.
  const held = useRef('');
  const heldFor = useRef(session);
  if (heldFor.current !== session) {
    heldFor.current = session;
    held.current = '';
  }
  if (text.trim()) held.current = text;
  const line = previewLine(text.trim() ? text : processing ? held.current : '');

  const live = useRef({ line, level, phase, scale, accent });
  live.current = { line, level, phase, scale, accent };
  const [fallbackWidth, setFallbackWidth] = useState(MIN_WIDTH);

  useEffect(() => {
    const element = canvas.current;
    if (!element) return;
    const renderer = PillRenderer.create(element);
    if (!renderer) {
      setFallback(true);
      return;
    }
    const motion = new Motion();
    const meter = new AutoLevel();
    const reduceQuery = matchMedia('(prefers-reduced-motion: reduce)');
    let painted = '';
    let cool = 0;
    let last = performance.now();
    let frame = 0;
    let shownRegion = regionFor(MIN_WIDTH);
    let pixelRatio = 0;
    let aligned = false;
    let accent: string | undefined;

    const tick = (now: number) => {
      frame = requestAnimationFrame(tick);
      if (document.hidden) return;
      const dt = (now - last) / 1000;
      last = now;
      const state = live.current;
      if (state.accent !== accent) {
        accent = state.accent;
        renderer.setAccent(accent);
      }
      const reduce = reduceQuery.matches;
      const ratio = window.devicePixelRatio * (state.scale / 0.85);
      if (ratio !== pixelRatio) {
        pixelRatio = ratio;
        element.width = Math.round(CANVAS_W * ratio);
        element.height = Math.round(CANVAS_H * ratio);
        aligned = false;
      }
      // The entrance animates the dock's scale; measure once it is still.
      if (!aligned && !element.parentElement?.getAnimations().some(entrance => entrance.playState === 'running')) {
        aligned = true;
        alignCanvas(element, state.scale / 0.85);
      }
      if (state.line !== painted) {
        if (!state.line) {
          motion.advance = 0;
          motion.pending = 0;
          motion.velocity = 0;
          motion.rest = 0;
        } else {
          const [advance, removed] = renderer.upload(state.line, removedPrefix(painted, state.line));
          motion.change(advance, removed);
        }
        painted = state.line;
      }
      const recording = state.phase === 'recording';
      const loud = meter.step(recording ? state.level : 0, Math.min(Math.max(dt, 0), 0.1));
      motion.step(dt, recording ? loud : 0, reduce);
      const target = state.phase === 'processing' ? 1 : 0;
      cool += (target - cool) * (reduce ? 1 : 1 - Math.exp(-Math.min(Math.max(dt, 0), 0.1) / 0.12));
      renderer.draw({
        width: motion.width(),
        level: motion.level,
        clock: motion.clock,
        processing: cool,
        failed: false,
        advance: motion.advance,
        pending: motion.pending,
        rest: motion.rest,
        reduce,
      }, element.width / CANVAS_W);
      // Grow the region before the caps get there; shrink only once they have.
      const wanted = regionFor(Math.max(motion.width(), motion.target()) + 2);
      if (wanted !== shownRegion) {
        shownRegion = wanted;
        setRegion(wanted);
      }
    };
    frame = requestAnimationFrame(tick);
    return () => {
      cancelAnimationFrame(frame);
      renderer.dispose();
    };
  }, []);

  // Without WebGL2 the same pill is drawn with CSS: the width follows the line.
  const measure = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    if (!fallback) return;
    const width = line ? Math.min(MAX_WIDTH, Math.max(MIN_WIDTH, (measure.current?.offsetWidth ?? 0) + 26)) : MIN_WIDTH;
    setFallbackWidth(width);
    setRegion(regionFor(width + 2));
  }, [fallback, line]);

  const status = paused ? 'En pausa' : processing ? 'Transcribiendo' : phase === 'recording' ? 'Escuchando' : phase === 'error' ? 'Revisar audio' : 'Listo';
  const sound = muted ? 'Restaurar sonido' : 'Mutear sonido';
  const pause = paused ? 'Reanudar' : 'Pausar';
  return (
    <div className="float-rig dictation-rig" onMouseDown={onDrag} data-phase={phase}>
      <div className="dictation-dock" data-hit="" data-width={region} data-open={controls}
        style={{ width: region + 8 }} tabIndex={0} role="group" aria-label="Dictado"
        onMouseEnter={() => setHover(true)} onMouseLeave={() => setHover(false)}
        onFocus={() => setFocus(true)} onBlur={event => {
          if (!event.currentTarget.contains(event.relatedTarget)) setFocus(false);
        }}>
        {fallback ? (
          <div className="dictation-css" data-words={Boolean(line)} style={{ width: fallbackWidth } as CSSProperties}>
            {line ? <span className="dictation-css-line"><span ref={measure}>{line}</span></span>
              : <span className="dictation-css-wave" aria-hidden="true">{[0, 1, 2, 3, 4].map(i => <i key={i} />)}</span>}
          </div>
        ) : (
          <canvas ref={canvas} className="dictation-canvas" aria-hidden="true"
            style={{ width: CANVAS_W, height: CANVAS_H, marginLeft: -CANVAS_W / 2, marginTop: -CANVAS_H / 2 }} />
        )}
        <span className="dictation-status" role="status">{status}</span>
        {controls && <div className="dictation-tools" data-hit="">
          <output aria-label="Tiempo grabado">{time}</output>
          <button type="button" aria-label={sound} title={sound} aria-pressed={muted} disabled={busy} onClick={() => onAction('mute')}>
            {muted ? <VolumeX /> : <Volume2 />}
          </button>
          <button type="button" aria-label={pause} title={pause} disabled={busy} onClick={() => onAction('pause')}>
            {paused ? <Play /> : <Pause />}
          </button>
          <button type="button" aria-label="Detener grabación" title="Detener grabación" disabled={busy} onClick={() => onAction('stop')}>
            <Square fill="currentColor" />
          </button>
        </div>}
      </div>
      {notice}
    </div>
  );
}
