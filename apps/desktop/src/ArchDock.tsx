import { useId, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode, type RefObject } from 'react';
import type { DockEdge } from './CaptureDock';

/**
 * Adaptive 4-sided sculpted silhouette ("arco / oreja"):
 * - edge="bottom": Horizontal, tools on bottom, arch protruding UP.
 * - edge="top":    Horizontal mirrored vertically, tools on top, arch protruding DOWN.
 * - edge="left":   Vertical, tools on left, ear protruding RIGHT.
 * - edge="right":  Vertical mirrored horizontally, tools on right, ear protruding LEFT.
 */
export default function ArchDock({
  top,
  bottom,
  edge = 'bottom',
  zoom = 1,
  dockRef,
  className = '',
  ariaLabel,
  session,
  style,
}: {
  top: ReactNode;
  bottom: ReactNode;
  edge?: DockEdge;
  zoom?: number;
  dockRef?: RefObject<HTMLDivElement | null>;
  className?: string;
  ariaLabel?: string;
  session?: string;
  style?: CSSProperties;
}) {
  const gradId = 'arch-glass-' + useId().replace(/:/g, '');
  const topRef = useRef<HTMLDivElement>(null);
  const botRef = useRef<HTMLDivElement>(null);
  const foldRef = useRef<HTMLDivElement>(null);
  const prevEdge = useRef<DockEdge>(edge);
  const vertical = edge === 'left' || edge === 'right';
  const [dims, setDims] = useState({ tw: 180, th: 36, bw: 420, bh: 44 });

  useLayoutEffect(() => {
    if (prevEdge.current === edge) return;
    prevEdge.current = edge;
    const el = foldRef.current;
    if (!el || typeof el.animate !== 'function') return;
    const fromTransform =
      edge === 'bottom'
        ? 'perspective(700px) rotateX(-24deg) scale(0.92, 0.86)'
        : edge === 'top'
          ? 'perspective(700px) rotateX(24deg) scale(0.92, 0.86)'
          : edge === 'left'
            ? 'perspective(700px) rotateY(24deg) scale(0.86, 0.92)'
            : 'perspective(700px) rotateY(-24deg) scale(0.86, 0.92)';
    const origin =
      edge === 'bottom'
        ? '50% 100%'
        : edge === 'top'
          ? '50% 0%'
          : edge === 'left'
            ? '0% 50%'
            : '100% 50%';
    el.style.transformOrigin = origin;
    el.animate(
      [
        { transform: fromTransform, opacity: 0.72 },
        { transform: 'perspective(700px) rotateX(0deg) rotateY(0deg) scale(1, 1)', opacity: 1 },
      ],
      { duration: 300, easing: 'cubic-bezier(0.22, 1, 0.36, 1)' }
    );
  }, [edge]);

  useLayoutEffect(() => {
    const measure = () => {
      const t = topRef.current;
      const b = botRef.current;
      if (!t || !b) return;
      const next = {
        tw: Math.ceil(t.offsetWidth),
        th: Math.ceil(t.offsetHeight),
        bw: Math.ceil(b.offsetWidth),
        bh: Math.ceil(b.offsetHeight),
      };
      setDims(prev =>
        prev.tw === next.tw && prev.th === next.th && prev.bw === next.bw && prev.bh === next.bh ? prev : next
      );
    };
    measure();
    const ro = new ResizeObserver(measure);
    if (topRef.current) ro.observe(topRef.current);
    if (botRef.current) ro.observe(botRef.current);
    return () => ro.disconnect();
  }, [edge]);

  const { tw, th, bw, bh } = dims;
  const p = 1;
  let W: number;
  let H: number;
  let d: string;

  if (edge === 'bottom') {
    W = Math.max(bw, tw + 64);
    H = th + bh;
    const x0 = (W - tw) / 2;
    const x1 = x0 + tw;
    const rTop = 13, rFillet = 16, rBot = 14;
    d = [
      `M ${x0 + rTop} ${p}`,
      `L ${x1 - rTop} ${p}`,
      `Q ${x1} ${p} ${x1} ${rTop}`,
      `L ${x1} ${th - rFillet}`,
      `Q ${x1} ${th} ${x1 + rFillet} ${th}`,
      `L ${W - rBot} ${th}`,
      `Q ${W - p} ${th} ${W - p} ${th + rBot}`,
      `L ${W - p} ${H - rBot}`,
      `Q ${W - p} ${H - p} ${W - rBot} ${H - p}`,
      `L ${rBot} ${H - p}`,
      `Q ${p} ${H - p} ${p} ${H - rBot}`,
      `L ${p} ${th + rBot}`,
      `Q ${p} ${th} ${rBot} ${th}`,
      `L ${x0 - rFillet} ${th}`,
      `Q ${x0} ${th} ${x0} ${th - rFillet}`,
      `L ${x0} ${rTop}`,
      `Q ${x0} ${p} ${x0 + rTop} ${p}`,
      'Z',
    ].join(' ');
  } else if (edge === 'top') {
    // Horizontal mirrored vertically: tools bar on top (0..bh), arch hanging DOWN (bh..H)
    W = Math.max(bw, tw + 64);
    H = bh + th;
    const x0 = (W - tw) / 2;
    const x1 = x0 + tw;
    const rMain = 14, rFillet = 16, rArch = 13;
    d = [
      `M ${rMain} ${p}`,
      `L ${W - rMain} ${p}`,
      `Q ${W - p} ${p} ${W - p} ${rMain}`,
      `L ${W - p} ${bh - rMain}`,
      `Q ${W - p} ${bh} ${W - rMain} ${bh}`,
      `L ${x1 + rFillet} ${bh}`,
      `Q ${x1} ${bh} ${x1} ${bh + rFillet}`,
      `L ${x1} ${H - rArch}`,
      `Q ${x1} ${H - p} ${x1 - rArch} ${H - p}`,
      `L ${x0 + rArch} ${H - p}`,
      `Q ${x0} ${H - p} ${x0} ${H - rArch}`,
      `L ${x0} ${bh + rFillet}`,
      `Q ${x0} ${bh} ${x0 - rFillet} ${bh}`,
      `L ${rMain} ${bh}`,
      `Q ${p} ${bh} ${p} ${bh - rMain}`,
      `L ${p} ${rMain}`,
      `Q ${p} ${p} ${rMain} ${p}`,
      'Z',
    ].join(' ');
  } else if (edge === 'left') {
    // Vertical: tools bar on left (0..bw), ear protruding RIGHT (bw..W)
    W = bw + tw;
    H = Math.max(bh, th + 64);
    const y0 = (H - th) / 2;
    const y1 = y0 + th;
    const rSide = 12, rFillet = 15, rMain = 14;
    d = [
      `M ${rMain} ${p}`,
      `L ${bw - rMain} ${p}`,
      `Q ${bw} ${p} ${bw} ${rMain}`,
      `L ${bw} ${y0 - rFillet}`,
      `Q ${bw} ${y0} ${bw + rFillet} ${y0}`,
      `L ${W - rSide} ${y0}`,
      `Q ${W - p} ${y0} ${W - p} ${y0 + rSide}`,
      `L ${W - p} ${y1 - rSide}`,
      `Q ${W - p} ${y1} ${W - rSide} ${y1}`,
      `L ${bw + rFillet} ${y1}`,
      `Q ${bw} ${y1} ${bw} ${y1 + rFillet}`,
      `L ${bw} ${H - rMain}`,
      `Q ${bw} ${H - p} ${bw - rMain} ${H - p}`,
      `L ${rMain} ${H - p}`,
      `Q ${p} ${H - p} ${p} ${H - rMain}`,
      `L ${p} ${rMain}`,
      `Q ${p} ${p} ${rMain} ${p}`,
      'Z',
    ].join(' ');
  } else {
    // edge === 'right' — Vertical mirrored horizontally: ear protruding LEFT (0..tw), tools bar on right (tw..W)
    W = tw + bw;
    H = Math.max(bh, th + 64);
    const y0 = (H - th) / 2;
    const y1 = y0 + th;
    const rSide = 12, rFillet = 15, rMain = 14;
    d = [
      `M ${tw + rMain} ${p}`,
      `L ${W - rMain} ${p}`,
      `Q ${W - p} ${p} ${W - p} ${rMain}`,
      `L ${W - p} ${H - rMain}`,
      `Q ${W - p} ${H - p} ${W - rMain} ${H - p}`,
      `L ${tw + rMain} ${H - p}`,
      `Q ${tw} ${H - p} ${tw} ${H - rMain}`,
      `L ${tw} ${y1 + rFillet}`,
      `Q ${tw} ${y1} ${tw - rFillet} ${y1}`,
      `L ${rSide} ${y1}`,
      `Q ${p} ${y1} ${p} ${y1 - rSide}`,
      `L ${p} ${y0 + rSide}`,
      `Q ${p} ${y0} ${rSide} ${y0}`,
      `L ${tw - rFillet} ${y0}`,
      `Q ${tw} ${y0} ${tw} ${y0 - rFillet}`,
      `L ${tw} ${rMain}`,
      `Q ${tw} ${p} ${tw + rMain} ${p}`,
      'Z',
    ].join(' ');
  }

  d = circularCorners(d);

  const archPosStyle: CSSProperties =
    edge === 'bottom'
      ? { position: 'absolute', top: 0, left: '50%', transform: 'translateX(-50%)', display: 'inline-flex', alignItems: 'center', gap: 4, padding: '5px 9px 3px', whiteSpace: 'nowrap' }
      : edge === 'top'
        ? { position: 'absolute', bottom: 0, left: '50%', transform: 'translateX(-50%)', display: 'inline-flex', alignItems: 'center', gap: 4, padding: '3px 9px 5px', whiteSpace: 'nowrap' }
        : edge === 'left'
          ? { position: 'absolute', right: 0, top: '50%', transform: 'translateY(-50%)', display: 'inline-flex', flexDirection: 'column', alignItems: 'center', gap: 4, padding: '8px 6px 8px 3px', whiteSpace: 'nowrap' }
          : { position: 'absolute', left: 0, top: '50%', transform: 'translateY(-50%)', display: 'inline-flex', flexDirection: 'column', alignItems: 'center', gap: 4, padding: '8px 3px 8px 6px', whiteSpace: 'nowrap' };

  const barPosStyle: CSSProperties =
    edge === 'bottom'
      ? { position: 'absolute', bottom: 0, left: '50%', transform: 'translateX(-50%)', display: 'inline-flex', alignItems: 'center', gap: 2, padding: '5px 7px', whiteSpace: 'nowrap' }
      : edge === 'top'
        ? { position: 'absolute', top: 0, left: '50%', transform: 'translateX(-50%)', display: 'inline-flex', alignItems: 'center', gap: 2, padding: '5px 7px', whiteSpace: 'nowrap' }
        : edge === 'left'
          ? { position: 'absolute', left: 0, top: '50%', transform: 'translateY(-50%)', display: 'inline-flex', flexDirection: 'column', alignItems: 'center', gap: 2, padding: '7px 5px', whiteSpace: 'nowrap' }
          : { position: 'absolute', right: 0, top: '50%', transform: 'translateY(-50%)', display: 'inline-flex', flexDirection: 'column', alignItems: 'center', gap: 2, padding: '7px 5px', whiteSpace: 'nowrap' };

  return (
    <div
      ref={dockRef}
      className={`arch-dock ${className}`}
      aria-label={ariaLabel}
      data-session={session}
      data-edge={edge}
      data-vertical={vertical}
      style={{ position: 'relative', width: W, height: H, zoom, '--dock-zoom': zoom, userSelect: 'none', ...style } as CSSProperties}
    >
      <div
        ref={foldRef}
        data-edge={edge}
        style={{ position: 'relative', width: W, height: H }}
      >
        <svg
          width={W}
          height={H}
          viewBox={`0 0 ${W} ${H}`}
          style={{
            position: 'absolute',
            inset: 0,
            filter: 'drop-shadow(0 2px 5px rgba(0, 0, 0, 0.36))',
            pointerEvents: 'none',
          }}
        >
          <defs>
            <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor="var(--arch-fill-top, rgba(22, 22, 24, 0.96))" />
              <stop offset="100%" stopColor="var(--arch-fill-bot, rgba(16, 16, 18, 0.98))" />
            </linearGradient>
          </defs>
          <path
            d={d}
            fill={`url(#${gradId})`}
            stroke="var(--arch-stroke, rgba(255, 255, 255, 0.13))"
            strokeWidth="1.2"
          />
        </svg>

        <div ref={topRef} className="arch-dock-top" style={archPosStyle}>
          {top}
        </div>

        <div ref={botRef} className="arch-dock-bottom" style={barPosStyle}>
          {bottom}
        </div>
      </div>
    </div>
  );
}

/**
 * Turns every `Q` corner of the silhouette into a true circular arc. Quadratic
 * corners pinch where the tab meets the bar; arcs keep one constant radius so the
 * joints read as a single smooth shape.
 */
function circularCorners(path: string): string {
  const tokens = path.trim().split(/\s+/);
  const out: string[] = [];
  let x = 0, y = 0;
  for (let i = 0; i < tokens.length; ) {
    const command = tokens[i++];
    if (command === 'M' || command === 'L') {
      x = Number(tokens[i++]); y = Number(tokens[i++]);
      out.push(command, String(x), String(y));
    } else if (command === 'Q') {
      const cx = Number(tokens[i++]), cy = Number(tokens[i++]);
      const nx = Number(tokens[i++]), ny = Number(tokens[i++]);
      const r = Math.min(Math.hypot(cx - x, cy - y), Math.hypot(nx - cx, ny - cy));
      const sweep = (cx - x) * (ny - cy) - (cy - y) * (nx - cx) > 0 ? 1 : 0;
      out.push('A', String(r), String(r), '0', '0', String(sweep), String(nx), String(ny));
      x = nx; y = ny;
    } else {
      out.push(command);
    }
  }
  return out.join(' ');
}
