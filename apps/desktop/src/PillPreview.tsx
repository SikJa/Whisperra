import { useEffect, useRef, useState } from 'react';
import { AutoLevel, HEIGHT, MAX_WIDTH, Motion, PillRenderer, previewLine, removedPrefix } from './dictation-pill-gl';
import './pill-preview.css';

/** Same canvas margin as the recorder pill. */
const MARGIN = 4;
const CANVAS_W = MAX_WIDTH + MARGIN * 2;
const CANVAS_H = HEIGHT + MARGIN * 2;

const WORDS = 'Así se ve el dictado: las palabras entran por la derecha mientras hablás.'.split(' ');
/** Demo timeline, in seconds: listening, words (live engines only), hold, processing, pause. */
const LISTEN = 2.2;
const WORD_EVERY = 0.32;
const HOLD = 1.1;
const PROCESS = 1.5;
const GAP = 0.7;

/** A speech-like peak amplitude (0-1) for the synthetic microphone. */
function voice(t: number) {
  const syllables = 0.5 + 0.5 * Math.sin(t * 13.1) * Math.sin(t * 4.7 + 1.3);
  const phrase = 0.55 + 0.45 * Math.sin(t * 1.9);
  return Math.max(0, syllables * phrase) * 0.6;
}

type Props = {
  /** Whether the current engine writes live words; otherwise only bars and processing. */
  live: boolean;
  /** Display scale: the canvas is drawn sharp at that size and scaled with a transform. */
  zoom?: number;
  /** Accent colour ('' or undefined for the original red). */
  accent?: string;
  /** Widest the pill gets, in points, for stages narrower than the recorder. */
  maxWidth?: number;
};

/**
 * Looping demo of the dictation pill for Apariencia and the Inicio card. It runs the
 * same shader and motion as the recorder, fed by a synthetic voice and a sample phrase.
 */
export default function PillPreview({ live, zoom = 1, accent = '', maxWidth = MAX_WIDTH }: Props) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [failed, setFailed] = useState(false);
  const options = useRef({ live, zoom, accent, maxWidth });
  options.current = { live, zoom, accent, maxWidth };

  useEffect(() => {
    const element = canvas.current;
    if (!element) return;
    const renderer = PillRenderer.create(element);
    if (!renderer) {
      setFailed(true);
      return;
    }
    const reduceQuery = matchMedia('(prefers-reduced-motion: reduce)');
    let motion = new Motion();
    let meter = new AutoLevel();
    let painted = '';
    let cool = 0;
    let t = 0;
    let last = performance.now();
    let frame = 0;
    let visible = true;
    let pixelRatio = 0;
    let shownAccent: string | undefined;
    /** Width the parent leaves for the pill, in screen pixels. */
    let room = Infinity;

    const tick = (now: number) => {
      frame = 0;
      if (!visible) return;
      frame = requestAnimationFrame(tick);
      if (document.hidden) {
        last = now;
        return;
      }
      const dt = Math.min(Math.max((now - last) / 1000, 0), 0.1);
      last = now;
      const { live: showWords, zoom: scale, accent: wanted, maxWidth: widest } = options.current;
      if (wanted !== shownAccent) {
        shownAccent = wanted;
        renderer.setAccent(wanted);
      }
      const reduce = reduceQuery.matches;
      const ratio = window.devicePixelRatio * scale;
      if (ratio !== pixelRatio) {
        pixelRatio = ratio;
        element.width = Math.round(CANVAS_W * ratio);
        element.height = Math.round(CANVAS_H * ratio);
      }
      const speaking = showWords ? WORDS.length * WORD_EVERY + HOLD : 3.2;
      const cycle = LISTEN + speaking + PROCESS + GAP;
      t = reduce ? LISTEN + speaking - 0.01 : t + dt;
      if (t >= cycle) {
        t = 0;
        motion = new Motion();
        meter = new AutoLevel();
        painted = '';
      }
      const recording = t < LISTEN + speaking;
      const processing = !recording && t < LISTEN + speaking + PROCESS;
      const count = showWords && t > LISTEN ? Math.min(WORDS.length, Math.floor((t - LISTEN) / WORD_EVERY) + 1) : 0;
      const line = previewLine(recording || processing ? WORDS.slice(0, count).join(' ') : '');
      if (line !== painted) {
        if (!line) {
          motion.advance = 0;
          motion.pending = 0;
          motion.velocity = 0;
          motion.rest = 0;
        } else {
          const [advance, removed] = renderer.upload(line, removedPrefix(painted, line));
          motion.change(advance, removed);
        }
        painted = line;
      }
      const loud = meter.step(recording ? voice(t) : 0, Math.max(dt, 1e-3));
      motion.step(dt, recording ? loud : 0, reduce);
      cool += ((processing ? 1 : 0) - cool) * (reduce ? 1 : 1 - Math.exp(-dt / 0.12));
      renderer.draw({
        width: Math.min(motion.width(), widest, room / scale - MARGIN),
        level: motion.level,
        clock: motion.clock,
        processing: cool,
        failed: false,
        advance: motion.advance,
        pending: motion.pending,
        rest: motion.rest,
        reduce,
      }, element.width / CANVAS_W);
    };

    const observer = new IntersectionObserver(entries => {
      visible = entries.some(entry => entry.isIntersecting);
      if (visible && !frame) {
        last = performance.now();
        frame = requestAnimationFrame(tick);
      }
    });
    observer.observe(element);
    const sizes = new ResizeObserver(([entry]) => { room = entry.contentRect.width; });
    if (element.parentElement) sizes.observe(element.parentElement);
    frame = requestAnimationFrame(tick);
    return () => {
      cancelAnimationFrame(frame);
      observer.disconnect();
      sizes.disconnect();
      renderer.dispose();
    };
  }, []);

  if (failed) return <span className="pill-preview-fallback" aria-hidden="true"><i /><i /><i /><i /><i /></span>;
  return <canvas ref={canvas} className="pill-preview" aria-hidden="true" style={{ width: CANVAS_W, height: CANVAS_H, transform: `scale(${zoom})` }} />;
}
