import { useEffect, useRef, useState, type CSSProperties } from 'react';
import { Check, Volume1, Volume2, VolumeX } from 'lucide-react';
import { SettingsSwitch } from './ResourceControls';
import { soundPairs } from './sound-pairs';
import type { Settings } from './client';
import { soundWaves } from './sound-waves';
import './sound-settings.css';

type Cue = 'start' | 'stop';
type Wave = { peaks: number[]; duration: number };
const BARS = 26;
const DEFAULT_VOLUME = 0.7;
const file = (id: string, cue: Cue) => `/sound-lab/${id}-${cue}.wav`;

// Waveforms are precomputed from the same WAV files (see sound-waves.ts).
const waveOf = (id: string, cue: Cue): Wave | undefined => soundWaves[`${id}-${cue}`];

function Bars({ peaks }: { peaks: number[] }) {
  return <svg viewBox={`0 0 ${BARS * 4} 28`} preserveAspectRatio="none" aria-hidden="true">
    {peaks.map((peak, index) => {
      const height = Math.max(2, peak * 26);
      return <rect key={index} x={index * 4 + 1} y={14 - height / 2} width="2" height={height} rx="1" />;
    })}
  </svg>;
}

function WaveHalf({ id, name, cue, playing, run, onPlay }: {
  id: string; name: string; cue: Cue; playing: boolean; run: number; onPlay: () => void;
}) {
  const wave = waveOf(id, cue);
  const peaks = wave?.peaks ?? Array.from({ length: BARS }, () => 0.12);
  const label = cue === 'start' ? 'Inicio' : 'Fin';
  return <button
    type="button"
    className="snd-wave"
    data-playing={playing}
    data-ready={Boolean(wave)}
    style={{ '--snd-dur': `${Math.max(0.2, wave?.duration ?? 0.6)}s` } as CSSProperties}
    onClick={onPlay}
    aria-label={`Escuchar ${cue === 'start' ? 'inicio' : 'fin'} de ${name}`}
  >
    <span className="snd-wave-bars">
      <Bars peaks={peaks} />
      <span className="snd-wave-fill" key={playing ? run : 'idle'}><Bars peaks={peaks} /></span>
    </span>
    <span className="snd-wave-label">{label}</span>
  </button>;
}

export default function SoundSettings({ settings, patch, onError }: {
  settings: Settings;
  patch: (change: Partial<Settings>) => void;
  onError: (message: string) => void;
}) {
  const audio = useRef<HTMLAudioElement | null>(null);
  const timers = useRef<ReturnType<typeof setTimeout>[]>([]);
  const generation = useRef(0);
  const [playing, setPlaying] = useState('');
  const [run, setRun] = useState(0);
  const volume = Math.max(0, Math.min(1, settings.soundVolume ?? DEFAULT_VOLUME));
  const volumeRef = useRef(volume);
  volumeRef.current = volume;
  useEffect(() => { if (audio.current) audio.current.volume = volume; }, [volume]);

  function stop() {
    generation.current++;
    timers.current.forEach(clearTimeout);
    timers.current = [];
    audio.current?.pause();
    audio.current = null;
    setPlaying('');
  }
  useEffect(() => stop, []);

  function play(theme: string, cue: Cue, token: number, then?: () => void) {
    const sample = new Audio(file(theme, cue));
    sample.volume = volumeRef.current;
    audio.current = sample;
    setPlaying(`${theme}:${cue}`);
    setRun(value => value + 1);
    sample.onended = () => {
      if (generation.current !== token) return;
      if (then) timers.current.push(setTimeout(() => { if (generation.current === token) then(); }, 260));
      else setPlaying('');
    };
    void sample.play().then(() => {
      if (generation.current !== token) sample.pause();
    }).catch(() => {
      if (generation.current === token) {
        setPlaying('');
        onError('No se pudo reproducir la muestra de sonido.');
      }
    });
    // Safety net if the element never reports the end.
    timers.current.push(setTimeout(() => { if (generation.current === token && !then) setPlaying(''); }, 4000));
  }

  function preview(theme: string, cue: Cue | 'pair') {
    stop();
    const token = generation.current;
    if (cue === 'pair') play(theme, 'start', token, () => play(theme, 'stop', token));
    else play(theme, cue, token);
  }

  function selectTheme(id: string) {
    patch({ soundTheme: id });
    preview(id, 'pair');
  }

  const VolumeIcon = volume === 0 ? VolumeX : volume < 0.5 ? Volume1 : Volume2;
  return (
    <div className="snd">
      <div className="swift-group snd-controls">
        <div className="form-row">
          <label htmlFor="sounds-on">
            Sonidos de grabación
            <span>Aviso sutil al iniciar y terminar cada dictado.</span>
          </label>
          <SettingsSwitch
            id="sounds-on"
            label="Activar sonidos"
            checked={settings.sounds}
            onChange={sounds => patch({ sounds })}
          />
        </div>
        <div className="form-row snd-volume-row" data-disabled={!settings.sounds}>
          <label htmlFor="sound-volume">Volumen</label>
          <div className="snd-volume">
            <VolumeIcon size={16} aria-hidden="true" />
            <input
              id="sound-volume"
              type="range"
              min={0}
              max={1}
              step={0.01}
              value={volume}
              disabled={!settings.sounds}
              aria-valuetext={`${Math.round(volume * 100)} %`}
              style={{ '--range-progress': `${volume * 100}%` } as CSSProperties}
              onChange={event => patch({ soundVolume: Number(event.target.value) })}
              onPointerUp={() => { if (settings.sounds) preview(settings.soundTheme || soundPairs[0].id, 'start'); }}
              onKeyUp={event => { if (settings.sounds && event.key.startsWith('Arrow')) preview(settings.soundTheme || soundPairs[0].id, 'start'); }}
            />
            <output htmlFor="sound-volume">{Math.round(volume * 100)} %</output>
          </div>
        </div>
      </div>

      <div className="snd-head">
        <h3>Tema</h3>
        <span>Tocá una tarjeta para elegirla y escuchar el par. Tocá Inicio o Fin para oír cada uno.</span>
      </div>
      <div className="snd-grid" role="radiogroup" aria-label="Tema de sonidos" data-muted={!settings.sounds}>
        {soundPairs.map(pair => {
          const selected = settings.soundTheme === pair.id;
          const active = playing.startsWith(`${pair.id}:`);
          return (
            <div className="snd-card" key={pair.id} data-selected={selected} data-active={active}>
              <button
                type="button"
                className="snd-pick"
                role="radio"
                aria-checked={selected}
                onClick={() => selectTheme(pair.id)}
              >
                <span className="snd-check" aria-hidden="true">{selected && <Check size={11} strokeWidth={3} />}</span>
                <span className="snd-name">
                  <strong>{pair.name}</strong>
                  <small>{pair.note}</small>
                </span>
              </button>
              <div className="snd-waves">
                {(['start', 'stop'] as const).map(cue => <WaveHalf
                  key={cue}
                  id={pair.id}
                  name={pair.name}
                  cue={cue}
                  run={run}
                  playing={playing === `${pair.id}:${cue}`}
                  onPlay={() => preview(pair.id, cue)}
                />)}
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
