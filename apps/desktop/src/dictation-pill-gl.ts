// WebGL2 port of the "blood" live dictation pill from Hex
// (github.com/kartikkabadi/hex, src/rune_hud/blood.wgsl + blood.rs,
// MIT License, Copyright (c) 2026 Christopher Langton).
// The shader, geometry and motion constants are kept as in the original;
// only the host (WebGL2 + a 2D canvas for the glyph mask) changed. The colours
// are uniforms derived from one accent; the default accent gives the original.
// The newest words pass under a magnifier, and the glyphs are rasterised at the
// resolution of the screen (the original drew them at a fixed 2x).

export const HEIGHT = 28;
export const MIN_WIDTH = 48;
export const MAX_WIDTH = 315;
export const PADDING = 26;
/** Glyph mask, in points. */
const MASK_W = 512;
const MASK_H = 32;
const END = MASK_W - 4;
/** Mask texels per screen pixel: one bilinear tap then averages exactly 2x2. */
const OVERSAMPLE = 2;
const MAX_PENDING = 152;
/** The newest suffix kept for the pill, as in `blood_route::PREVIEW_BYTES`. */
export const PREVIEW_CHARS = 768;
const FONT_SIZE = 12;
const FONT = '"Segoe UI Variable Text", "Segoe UI", system-ui, sans-serif';
const TRACKING = 0.18;
/** Baseline below the centre of the pill, in ems. */
const BASELINE = 0.36;

/**
 * Magnifier over the newest words, in points from the end of the line: full zoom up to
 * `LENS_FLAT`, then it eases back to normal size at `LENS_END`.
 */
const LENS_ZOOM = 1.4;
const LENS_FLAT = 26;
const LENS_END = 62;
const LENS_K = 1 - 1 / LENS_ZOOM;
/** Integral of the lens strength from the end of the line; same curve as `lens_area` below. */
function lensArea(u: number) {
  const t = Math.min(Math.max((u - LENS_FLAT) / (LENS_END - LENS_FLAT), 0), 1);
  return Math.min(u, LENS_FLAT) + (LENS_END - LENS_FLAT) * (t - t ** 3 + t ** 4 / 2);
}
/** Room the last `length` points of the line take once magnified. */
export function lensWidth(length: number) {
  let width = length;
  for (let i = 0; i < 12; i++) width = length + LENS_K * lensArea(width);
  return width;
}

const VERTEX = `#version 300 es
void main() {
  vec2 v = vec2(gl_VertexID == 1 ? 3.0 : -1.0, gl_VertexID == 2 ? 3.0 : -1.0);
  gl_Position = vec4(v, 0.0, 1.0);
}`;

const FRAGMENT = `#version 300 es
precision highp float;
uniform vec4 u_layout; // center in pixels (top-left origin), pixels per point, width
uniform vec4 u_light;  // envelope, clock, processing, failure
uniform vec4 u_text;   // line advance, pending advance, seconds at rest, reduce motion
uniform vec4 u_lens;   // strength, full zoom up to, normal size from, magnified line advance
uniform vec4 u_mask;   // density, line end, radius, horizontal padding
uniform float u_height;
uniform sampler2D u_glyphs;
// Palette (see PALETTE_RED): rim base, hot rim, interior tint, glass light, glint, failure mark, meter.
uniform vec3 u_pal[10];
out vec4 out_color;

float ink(vec2 uv) { return textureLod(u_glyphs, uv, 0.0).a; }

// Magnifier strength at a distance from the end of the line, and its integral.
float lens_at(float u) { return 1.0 - smoothstep(u_lens.y, u_lens.z, u); }
float lens_area(float u) {
  float t = clamp((u - u_lens.y) / (u_lens.z - u_lens.y), 0.0, 1.0);
  return min(u, u_lens.y) + (u_lens.z - u_lens.y) * (t - t * t * t + 0.5 * t * t * t * t);
}

// The newest words are magnified evenly in both axes. At the other edge the
// letters bend back into the glass as they slip out of view.
vec3 letters(vec2 p, float half_w) {
  float left = half_w + p.x;
  float right = half_w - p.x;
  float bend = p.y * p.y;
  float inset = max(u_mask.w, half_w - u_lens.w * 0.5);
  float room = 2.0 * (half_w - inset);
  float fits = room - u_lens.x * lens_area(room);
  float pending = clamp(u_text.x - fits, 0.0, u_text.y);
  // Only a line longer than the pill slips under the far edge; a short one stays clean.
  float slip = (1.0 - smoothstep(3.0, 19.0, left - 0.02 * bend)) * (1.0 - u_text.w)
    * smoothstep(0.0, 10.0, u_text.x - pending - fits);
  float from_end = right - inset;
  float zoom = lens_at(from_end);
  float x = u_mask.y - pending - (from_end - u_lens.x * lens_area(from_end));
  // At rest, normal-size letters sit on the pixel grid.
  float rest = smoothstep(0.05, 0.3, u_text.z) * (1.0 - smoothstep(0.0, 0.08, zoom));
  x = mix(x, round(x * u_mask.x) / u_mask.x, rest);
  vec2 curved = vec2(x + slip * (1.55 + 0.027 * bend), p.y * (1.0 - u_lens.x * zoom) / (1.0 + 0.34 * slip));
  vec2 texel = u_mask.x / vec2(textureSize(u_glyphs, 0));
  vec2 uv = curved * texel + vec2(0.0, 0.5);
  // Slight colour fringe where the glass curves: the rim of the magnifier and the far edge.
  float fringe = max(0.45 * 4.0 * zoom * (1.0 - zoom) * abs(p.y) / u_mask.z, slip);
  vec2 prism = vec2(0.71, 0.12) * fringe * texel;
  vec3 coverage = vec3(ink(uv - prism), ink(uv), ink(uv + prism));
  float fade = smoothstep(3.0, 13.0, left) * smoothstep(3.0, 12.0, right);
  float near = exp(-max(0.0, right - 21.0) * 0.011);
  float fresh = max(near * (0.6 + 0.4 * exp(-1.8 * u_text.z)), zoom);
  return coverage * fade * mix(vec3(0.74, 0.75, 0.75), vec3(0.99, 0.98, 0.96), fresh);
}

// A compact level meter fills the space until the first words arrive.
float meter(vec2 p, float level, float time, float aa) {
  float bar = clamp(roundEven(p.x / 4.0), -2.0, 2.0);
  float wave = 0.72 + 0.28 * cos(time * 13.0 - bar * 1.7);
  float h = (1.0 + 6.0 * level * wave) * (1.0 - 0.28 * abs(bar));
  float d = length(vec2(p.x - bar * 4.0, max(abs(p.y) - h, 0.0)));
  return 1.0 - smoothstep(1.05 - aa, 1.05 + aa, d);
}

void main() {
  vec2 pos = vec2(gl_FragCoord.x, u_height - gl_FragCoord.y);
  vec2 p = (pos - u_layout.xy) / u_layout.z;
  float half_w = u_layout.w * 0.5;
  float radius = u_mask.z;
  float cap = half_w - radius;
  vec2 delta = p - vec2(clamp(p.x, -cap, cap), 0.0);
  float depth = radius - length(delta);
  float aa = 0.68 / u_layout.z;
  if (depth < -aa) { out_color = vec4(0.0); return; }
  vec2 normal = delta / max(0.0001, length(delta));
  float time = u_light.y;
  float processing = u_light.z;
  bool failed = u_light.w > 0.5;
  float angle = time * 5.6 + 0.7;
  float orbit = pow(max(0.0, dot(normal, vec2(cos(angle), sin(angle)))), 5.0);
  float stretch = smoothstep(0.0, 27.0, cap);
  float pulse = 0.68 + 0.32 * sin(time * 8.0);
  float level = mix(min(1.0, u_light.x * (1.0 + stretch)), pulse, processing);
  float speech = level * stretch;
  float distance_ = max(0.0, cap - p.x);
  float arc = orbit * (0.83 - 0.14 * level);
  float hot = mix(arc, exp(-distance_ / mix(22.0, 32.5, speech)), stretch);
  float glow = mix(arc, exp(-distance_ / 21.5), stretch);
  float intensity = mix(0.36, 1.0, level);
  float rim = 1.0 - smoothstep(0.9 - aa, 0.9 + aa, depth);
  vec3 base = mix(u_pal[0], u_pal[1], stretch);
  vec3 line = mix(base, mix(u_pal[2], u_pal[3], level), hot);
  float falloff = exp(-max(0.0, depth - 0.85) / mix(2.7, 2.88, speech));
  float light = mix(0.28, 1.0, stretch) * intensity * glow * falloff;
  vec3 tint = mix(u_pal[4], u_pal[5], stretch);
  vec3 glass = tint + u_pal[6] * (light * mix(1.08, 1.315, speech));
  float facing = dot(vec2(abs(normal.x), -normal.y), vec2(0.68, 0.733));
  float bevel = 1.0 - smoothstep(0.0, 0.95, abs(depth - 1.35));
  float glint = smoothstep(0.84, 1.0, facing) * bevel;
  vec3 color = mix(mix(glass, line, rim), u_pal[7], 0.105 * glint);
  if (failed) {
    float stem = length(vec2(p.x, p.y - clamp(p.y, -5.0, 1.0)));
    float dot_ = length(p - vec2(0.0, 5.0));
    color = mix(color, u_pal[8], 1.0 - smoothstep(1.2 - aa, 1.2 + aa, min(stem, dot_)));
  } else if (u_text.x > 0.0) {
    vec3 glyph = letters(p, half_w);
    color += glyph * (1.0 - color);
  } else {
    color = mix(color, u_pal[9], meter(p, level, time, aa));
  }
  float alpha = smoothstep(-aa, aa, depth) * mix(0.97, 1.0, rim);
  out_color = vec4(color * alpha, alpha);
}`;

/** The original "blood" colours, in `u_pal` order. */
const PALETTE_RED: readonly (readonly [number, number, number])[] = [
  [0.255, 0.125, 0.14], [0.16, 0.09, 0.10],   // rim base, short and stretched
  [0.45, 0.12, 0.15], [0.875, 0.16, 0.225],   // hot rim, quiet and loud
  [0.061, 0.034, 0.038], [0.030, 0.039, 0.038], // interior tint, short and stretched
  [0.48, 0.019, 0.072],                         // glass light
  [1.0, 0.8, 0.76],                             // glint
  [1.0, 0.35, 0.4],                             // failure mark
  [1.0, 0.42, 0.46],                            // level meter
];
/** Index of the level meter in `PALETTE_RED`: the bars show the accent exactly. */
const METER = 9;
/** The original meter colour, (1.0, 0.42, 0.46): the accent of the original palette. */
export const PILL_RED = '#FF6B75';
/** Accents offered next to the colour picker; '' is the original red. */
export const PILL_ACCENTS: readonly { id: string; name: string; hex: string }[] = [
  { id: 'red', name: 'Rojo sangre', hex: '' },
  { id: 'violet', name: 'Morado', hex: '#A855F7' },
  { id: 'navy', name: 'Azul profundo', hex: '#1D4ED8' },
  { id: 'mono', name: 'Blanco', hex: '#FFFFFF' },
  { id: 'emerald', name: 'Esmeralda', hex: '#10B981' },
];

type Hsl = [number, number, number];
function toHsl([r, g, b]: readonly number[]): Hsl {
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const l = (max + min) / 2;
  if (max === min) return [0, 0, l];
  const d = max - min;
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
  const h = max === r ? (g - b) / d + (g < b ? 6 : 0) : max === g ? (b - r) / d + 2 : (r - g) / d + 4;
  return [h / 6, s, l];
}
function fromHsl([h, s, l]: Hsl): [number, number, number] {
  if (s === 0) return [l, l, l];
  const q = l < 0.5 ? l * (1 + s) : l + s - l * s;
  const p = 2 * l - q;
  const channel = (t: number) => {
    t = ((t % 1) + 1) % 1;
    if (t < 1 / 6) return p + (q - p) * 6 * t;
    if (t < 1 / 2) return q;
    if (t < 2 / 3) return p + (q - p) * (2 / 3 - t) * 6;
    return p;
  };
  return [channel(h + 1 / 3), channel(h), channel(h - 1 / 3)];
}
function hexRgb(hex: string): [number, number, number] | null {
  const match = /^#?([0-9a-f]{6})$/i.exec(hex.trim());
  if (!match) return null;
  const value = parseInt(match[1], 16);
  return [(value >> 16) / 255, ((value >> 8) & 255) / 255, (value & 255) / 255];
}

/**
 * The pill palette for an accent. The level bars take the accent exactly; every
 * other original colour keeps its place relative to the red, turned to the accent's
 * hue and saturation, with its lightness eased so dark accents keep their glow. The
 * original red (or no accent) returns the original values exactly.
 */
export function pillPalette(accent?: string): Float32Array {
  const out = new Float32Array(PALETTE_RED.length * 3);
  const rgb = accent ? hexRgb(accent) : null;
  const reference = toHsl(hexRgb(PILL_RED)!);
  const target = rgb ? toHsl(rgb) : reference;
  const same = !rgb || accent!.trim().toUpperCase() === PILL_RED;
  const turn = target[0] - reference[0];
  const saturate = Math.min(target[1] / reference[1], 1.15);
  const lighten = Math.min(Math.max(Math.sqrt(target[2] / reference[2]), 0.92), 1.25);
  PALETTE_RED.forEach((color, index) => {
    let value: readonly number[] = color;
    if (!same) {
      const [h, s, l] = toHsl(color);
      value = index === METER ? rgb! : fromHsl([h + turn, Math.min(s * saturate, 1), Math.min(l * lighten, 1)]);
    }
    out.set(value, index * 3);
  });
  return out;
}

/** `blood.rs` Motion: reveals the newest words at a reading pace. */
export class Motion {
  clock = 0;
  level = 0;
  advance = 0;
  pending = 0;
  velocity = 0;
  speedLimit = 0;
  rest = 0;

  change(advance: number, removed: number) {
    const delta = advance + removed - this.advance;
    this.pending = Math.min(Math.max(this.pending + delta, 0), Math.min(MAX_PENDING, advance));
    this.speedLimit = this.advance === 0 ? 270 : Math.max(this.pending * 1.9, 145);
    this.advance = advance;
    if (this.pending === 0) this.velocity = 0;
    this.rest = 0;
  }

  step(dtIn: number, level: number, reduce: boolean) {
    if (reduce) {
      this.pending = 0;
      this.velocity = 0;
      this.level = 0.35;
      this.rest = 1;
      return;
    }
    const dt = Math.min(Math.max(dtIn, 0), 0.1);
    this.clock += dt;
    this.level = Math.max(Math.min(Math.max(level * 1.9, 0), 1), this.level * Math.exp(-dt / 0.19));
    if (this.pending === 0) {
      this.rest += dt;
      return;
    }
    const speed = Math.min(this.pending * 6.8, this.speedLimit);
    this.velocity += (speed - this.velocity) * (1 - Math.exp(-dt / 0.055));
    this.pending -= this.velocity * dt;
    if (this.pending < 0.15) {
      this.pending = 0;
      this.velocity = 0;
    }
  }

  width() {
    return Math.min(Math.max(lensWidth(this.advance - this.pending) + PADDING, MIN_WIDTH), MAX_WIDTH);
  }

  target() {
    return Math.min(Math.max(lensWidth(this.advance) + PADDING, MIN_WIDTH), MAX_WIDTH);
  }
}

const AUTO_MIN_SPAN = 16;
const AUTO_RANGE = 24;
const AUTO_ROOM_MARGIN = 5;
const AUTO_ATTACK = 0.04;
const ROOM_FALL = 0.3;
const ROOM_RISE = 6;
const AUTO_RELEASE = 3;
const NOISE_FLOOR = -60;
/** A speech peak sits about this far above its RMS (`classic.rs` PEAK_CREST). */
const PEAK_CREST = 9.5;

/**
 * `dot_scope::AutoLevel`: the speaker's recent peak reads as full and the
 * room as silent, so a quiet microphone moves the pill like a loud one.
 * Whispera reports the block peak (0-1), so it is shifted to an RMS estimate.
 */
export class AutoLevel {
  peak = -30;
  room = -55;
  private smooth = 0;

  step(peakAmplitude: number, h: number) {
    const db = Math.max(20 * Math.log10(Math.max(peakAmplitude, 0) + 1e-6) - PEAK_CREST, -120);
    const follow = (value: number, target: number, time: number) =>
      value + (target - value) * (1 - Math.exp(-h / Math.max(time, 1e-3)));
    this.room = follow(this.room, db, db < this.room ? ROOM_FALL : ROOM_RISE);
    const lowest = Math.max(this.room, NOISE_FLOOR) + AUTO_MIN_SPAN;
    this.peak = db > this.peak ? follow(this.peak, db, AUTO_ATTACK) : follow(this.peak, lowest, AUTO_RELEASE);
    this.peak = Math.max(this.peak, lowest);
    const low = Math.max(Math.max(this.room, NOISE_FLOOR) + AUTO_ROOM_MARGIN, this.peak - AUTO_RANGE);
    const level = Math.min(Math.max((db - low) / Math.max(this.peak - low, 1), 0), 1);
    // Amplitude response of the dot scope: fast attack, 150 ms release.
    const time = level > this.smooth ? 1 / (2 * Math.PI * 6.5) : 0.15;
    this.smooth += (level - this.smooth) * (1 - Math.exp(-h / time));
    return this.smooth;
  }
}

/**
 * When a bounded suffix rolls forward its width barely changes; measure the
 * discarded prefix so the remaining letters still slide left.
 */
export function removedPrefix(before: string, after: string) {
  const minOverlap = 32;
  if (before.length < minOverlap || after.length < minOverlap || after.startsWith(before)) return '';
  const start = before.indexOf(after.slice(0, minOverlap));
  return start < 0 ? '' : before.slice(0, start);
}

/** The newest suffix of a live partial, whitespace collapsed to spaces. */
export function previewLine(text: string) {
  return text.slice(Math.max(0, text.length - PREVIEW_CHARS)).trim().replace(/\s/g, ' ');
}

export type Frame = {
  width: number;
  level: number;
  clock: number;
  processing: number;
  failed: boolean;
  advance: number;
  pending: number;
  rest: number;
  reduce: boolean;
};

export class PillRenderer {
  private gl: WebGL2RenderingContext;
  private program: WebGLProgram;
  private texture: WebGLTexture;
  private mask: CanvasRenderingContext2D;
  private uniforms: Record<string, WebGLUniformLocation | null> = {};
  private palette = pillPalette();
  /** Mask texels per point, and the parity that puts the baseline between two pixel rows. */
  private density = OVERSAMPLE;
  private odd = 0;
  private text = '';

  private constructor(gl: WebGL2RenderingContext, program: WebGLProgram, texture: WebGLTexture, mask: CanvasRenderingContext2D) {
    this.gl = gl;
    this.program = program;
    this.texture = texture;
    this.mask = mask;
    for (const name of ['u_layout', 'u_light', 'u_text', 'u_mask', 'u_height', 'u_glyphs', 'u_pal', 'u_lens'])
      this.uniforms[name] = gl.getUniformLocation(program, name);
  }

  static create(canvas: HTMLCanvasElement): PillRenderer | null {
    const gl = canvas.getContext('webgl2', { premultipliedAlpha: true, alpha: true, antialias: false });
    if (!gl) return null;
    const compile = (type: number, source: string) => {
      const shader = gl.createShader(type)!;
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
        console.warn('pill shader', gl.getShaderInfoLog(shader));
        return null;
      }
      return shader;
    };
    const vs = compile(gl.VERTEX_SHADER, VERTEX);
    const fs = compile(gl.FRAGMENT_SHADER, FRAGMENT);
    if (!vs || !fs) return null;
    const program = gl.createProgram()!;
    gl.attachShader(program, vs);
    gl.attachShader(program, fs);
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) return null;
    const texture = gl.createTexture()!;
    gl.bindTexture(gl.TEXTURE_2D, texture);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
    const surface = document.createElement('canvas');
    const mask = surface.getContext('2d', { willReadFrequently: false });
    if (!mask) return null;
    return new PillRenderer(gl, program, texture, mask);
  }

  private font() {
    const ctx = this.mask;
    ctx.font = `450 ${FONT_SIZE * this.density}px ${FONT}`;
    (ctx as CanvasRenderingContext2D & { letterSpacing?: string }).letterSpacing = `${TRACKING * this.density}px`;
  }

  /** End of the line in the mask, on a whole texel. */
  private end() {
    return Math.round(END * this.density);
  }

  /** Sets the accent colour ('' or undefined for the original red). */
  setAccent(accent?: string) {
    this.palette = pillPalette(accent);
  }

  /** Right-aligns the newest end of the line in the mask; returns (advance, removed) in points. */
  upload(text: string, prefix: string): [number, number] {
    this.text = text;
    this.font();
    const width = Math.round(this.mask.measureText(text).width);
    const removed = prefix ? Math.round(this.mask.measureText(prefix).width) : 0;
    this.rasterize(width);
    return [width / this.density, removed / this.density];
  }

  private rasterize(width: number) {
    const ctx = this.mask;
    const surface = ctx.canvas;
    const w = Math.round(MASK_W * this.density);
    const h = 2 * Math.round(MASK_H * this.density / 2);
    if (surface.width !== w || surface.height !== h) {
      surface.width = w;
      surface.height = h;
    } else ctx.clearRect(0, 0, w, h);
    this.font();
    ctx.fillStyle = '#fff';
    ctx.textBaseline = 'alphabetic';
    ctx.textAlign = 'left';
    // Optical centre of the line, as the original, with the baseline between two pixel rows.
    const baseline = 2 * Math.round((BASELINE * FONT_SIZE * this.density - this.odd) / 2) + this.odd;
    ctx.fillText(this.text, this.end() - width, h / 2 + baseline);
    const gl = this.gl;
    gl.bindTexture(gl.TEXTURE_2D, this.texture);
    gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false);
    gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, surface);
  }

  /** Draws the glyphs again when the pill changes size or screen. */
  private fit(pixelsPerPoint: number, height: number) {
    const density = Math.min(Math.max(pixelsPerPoint, 0.5), 4) * OVERSAMPLE;
    const odd = height % 2;
    if (density === this.density && odd === this.odd) return;
    this.density = density;
    this.odd = odd;
    if (!this.text) return;
    this.font();
    this.rasterize(Math.round(this.mask.measureText(this.text).width));
  }

  draw(frame: Frame, pixelsPerPoint: number) {
    const gl = this.gl;
    const canvas = gl.canvas as HTMLCanvasElement;
    this.fit(pixelsPerPoint, canvas.height);
    gl.viewport(0, 0, canvas.width, canvas.height);
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.useProgram(this.program);
    const u = this.uniforms;
    gl.uniform4f(u.u_layout, canvas.width / 2, canvas.height / 2, pixelsPerPoint, frame.failed ? MIN_WIDTH : frame.width);
    gl.uniform4f(u.u_light, frame.level, frame.clock, frame.processing, frame.failed ? 1 : 0);
    gl.uniform4f(u.u_text, frame.advance, frame.pending, frame.rest, frame.reduce ? 1 : 0);
    gl.uniform4f(u.u_mask, this.density, this.end() / this.density, HEIGHT / 2, PADDING / 2);
    gl.uniform4f(u.u_lens, LENS_K, LENS_FLAT, LENS_END, lensWidth(frame.advance));
    gl.uniform1f(u.u_height, canvas.height);
    gl.uniform3fv(u.u_pal, this.palette);
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, this.texture);
    gl.uniform1i(u.u_glyphs, 0);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }

  dispose() {
    const gl = this.gl;
    gl.deleteTexture(this.texture);
    gl.deleteProgram(this.program);
    gl.getExtension('WEBGL_lose_context')?.loseContext();
  }
}

/**
 * Sizes the canvas to whole screen pixels and moves it onto the pixel grid. Centred inside
 * scaled boxes it lands on fractions of a pixel, and the browser blurs the text to fit.
 */
export function alignCanvas(canvas: HTMLCanvasElement, scale: number) {
  const unit = window.devicePixelRatio * scale;
  const style = canvas.style;
  style.width = `${canvas.width / unit}px`;
  style.height = `${canvas.height / unit}px`;
  style.translate = 'none';
  const box = canvas.getBoundingClientRect();
  const nudge = (edge: number) => (Math.round(edge * window.devicePixelRatio) - edge * window.devicePixelRatio) / unit;
  style.translate = `${nudge(box.left)}px ${nudge(box.top)}px`;
}
