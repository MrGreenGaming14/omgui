import type {ComposerGlowSettings} from '../shared/preferences';
import type {VoiceSignal} from './voicePeer';

export type GlowState = 'working' | 'waiting' | 'voice';
export type GlowBounds = {width: number; height: number; w: number; h: number; r: number};
export type GlowUpdate = {
  canvas?: OffscreenCanvas;
  state: Exclude<GlowState, 'voice'>;
  settings: ComposerGlowSettings;
  bounds: GlowBounds;
  reduced: boolean;
};

const tau = Math.PI * 2;
const spriteSize = 32;
const paletteSize = 128;

// Bake the radial falloff and smooth color transitions into one small atlas.
// A frame only needs textured quads, never a blur pass or a pixel readback.
function palette(settings: ComposerGlowSettings) {
  const colors = settings.palette === 'custom' ? settings.colors.map(hex => {
    const value = parseInt(hex.slice(1), 16);
    return [value >> 16, (value >> 8) & 255, value & 255];
  }) : {
    lime: [[190, 250, 93], [94, 228, 228], [84, 165, 255], [157, 149, 255], [207, 161, 255], [242, 207, 170]],
    sunset: [[191, 151, 255], [139, 169, 247], [49, 222, 204], [66, 204, 181], [255, 157, 76], [255, 135, 90], [216, 145, 230]],
    white: [[255, 255, 255]],
  }[settings.palette];
  const count = colors.length === 1 ? 1 : paletteSize;
  const atlas = new OffscreenCanvas(spriteSize * count, spriteSize);
  const brush = atlas.getContext('2d')!;
  for (let i = 0; i < count; i++) {
    const t = i / count * colors.length;
    const left = Math.floor(t);
    const mix = (1 - Math.cos(Math.PI * (t - left))) / 2;
    const next = colors[(left + 1) % colors.length];
    const rgb = colors[left].map((v, j) => Math.round(v + (next[j] - v) * mix)).join(' ');
    const x = (i + 0.5) * spriteSize, y = spriteSize / 2;
    const fade = brush.createRadialGradient(x, y, 0, x, y, y);
    fade.addColorStop(0, `rgb(${rgb})`);
    fade.addColorStop(0.25, `rgb(${rgb} / 0.8)`);
    fade.addColorStop(0.5, `rgb(${rgb} / 0.38)`);
    fade.addColorStop(0.75, `rgb(${rgb} / 0.09)`);
    fade.addColorStop(1, `rgb(${rgb} / 0)`);
    brush.fillStyle = fade;
    brush.fillRect(i * spriteSize, 0, spriteSize, spriteSize);
  }
  return atlas;
}

interface Point {x: number; y: number; t: number; taper: number; direction: number}

export class GlowCadence {
  private readonly period: number;
  private previous = 0;
  private next = 0;

  constructor(state: GlowState) {
    this.period = 1000 / (state === 'waiting' ? 30 : 60);
  }

  reset(now: number) {
    this.previous = now;
    this.next = now + this.period;
  }

  due(now: number) {
    const interval = now - this.previous;
    if (interval <= 0) return false;
    this.previous = now;
    // Pick the nearest display frame, allowing for rounded rAF timestamps.
    const halfFrame = Math.min(interval, this.period) / 2;
    if (now + halfFrame + 0.1 < this.next) return false;
    // Keep fractional deadlines across refreshes, but never replay missed draws.
    this.next = (now - this.next >= this.period / 2 ? now : this.next) + this.period;
    return true;
  }
}

export interface GlowPainter {
  refresh(bounds: GlowBounds, reduced: boolean): void;
  pause(): void;
}

export function painter(canvas: HTMLCanvasElement | OffscreenCanvas, state: GlowState, settings: ComposerGlowSettings,
  voice: VoiceSignal | null, clock: Pick<Window, 'requestAnimationFrame' | 'cancelAnimationFrame' | 'performance'>): GlowPainter {
  const ctx = canvas.getContext('2d')!;
  const atlas = palette(settings);
  const colors = atlas.width / spriteSize;
  const points: Point[] = [];
  const flares = [0.07, 0.51, 0.77, 0.32].map((at, i) => ({
    at: at + Math.random() * 0.05, start: i * 0.04 + (i > 1 ? 0.43 : 0) + Math.random() * 0.025,
    duration: 0.35 + Math.random() * 0.09, width: 0.016 + Math.random() * 0.01, pulse: 0,
  }));
  const envelope = new Float32Array(8);
  let width = 0, height = 0, step = 0;
  let edge: Path2D;
  let previous: GlowBounds | undefined;
  function resize(bounds: GlowBounds) {
    const {w, h, r} = bounds;
    if (previous && previous.w === w && previous.h === h && previous.r === r &&
        width === bounds.width && height === bounds.height) return;
    previous = bounds;
    width = bounds.width;
    height = bounds.height;
    const inset = (width - w) / 2;
    const scale = Math.min(0.65, 1024 / width, 512 / height);
    canvas.width = Math.ceil(width * scale);
    canvas.height = Math.ceil(height * scale);
    ctx.setTransform(canvas.width / width, 0, 0, canvas.height / height, 0, 0);
    edge = new Path2D();
    edge.roundRect(inset, inset, w, h, r);
    // Walk one half of the rounded rectangle and mirror the other.
    // The worker has no SVG DOM, and only corners need trigonometry.
    const horizontal = w - 2 * r, vertical = h - 2 * r, arc = Math.PI * r / 2;
    const half = horizontal + vertical + 2 * arc;
    const length = 2 * half;
    const count = Math.min(640, Math.ceil(length / 5));
    step = length / count;
    points.length = 0;
    for (let i = 0; i < count; i++) {
      const t = i / count;
      const d = (t * length) % half;
      let x: number, y: number;
      if (d < horizontal) {
        x = r + d;
        y = 0;
      } else if (d < horizontal + arc) {
        const angle = (d - horizontal) / r;
        x = w - r + r * Math.sin(angle);
        y = r - r * Math.cos(angle);
      } else if (d < horizontal + arc + vertical || !r) {
        x = w;
        y = r + d - horizontal - arc;
      } else {
        const angle = (half - d) / r;
        x = w - r + r * Math.sin(angle);
        y = h - r + r * Math.cos(angle);
      }
      if (t >= 0.5) {
        x = w - x;
        y = h - y;
      }
      const u = Math.max(0, Math.min(1, (Math.min(x, w - x) - r) / Math.min(82, w / 4)));
      points.push({x: x + inset, y: y + inset, t, taper: u * u * (3 - 2 * u), direction: y < h / 2 ? -1 : 1});
    }
  }

  function draw(time: number, elapsed: number, reduced: boolean) {
    const sound = reduced ? undefined : voice?.sample(settings.source);
    const travel = (time / (state === 'waiting' ? 28 : 7)) % 1;
    const rotation = tau * travel;
    if (sound) {
      // Stagger the response by up to 7 frames (~115 ms), not a simulated beat.
      envelope.copyWithin(1, 0);
      const target = sound.level;
      envelope[0] += (target - envelope[0]) * (1 - Math.exp(-elapsed / (target > envelope[0] ? 0.03 : 0.1)));
    } else {
      for (const flare of flares) {
        const age = (travel - flare.start) / flare.duration;
        flare.pulse = age > 0 && age < 1 ? Math.sin(Math.PI * age) ** 2 : 0;
      }
    }
    ctx.clearRect(0, 0, width, height);
    ctx.globalCompositeOperation = 'lighter';
    for (const {x, y, t, direction, taper} of points) {
      const phase = (t - travel + 1) % 1;
      const angle = tau * phase;
      const fold = 0.48 * Math.sin(4 * angle + rotation) + 0.32 * Math.cos(7 * angle - rotation)
        + 0.2 * Math.sin(13 * angle + rotation);
      const source = Math.floor(phase * colors) * spriteSize;
      let bloom = 0;
      if (!sound) {
        for (const flare of flares) {
          if (!flare.pulse) continue;
          const distance = Math.abs(phase - flare.at);
          const d = Math.min(distance, 1 - distance) / (0.014 + flare.width * flare.pulse);
          if (d < 3) bloom += flare.pulse * Math.exp(-0.5 * d * d);
        }
      }
      const radius = sound ? 13.5 + 5 * fold * taper + 3 * envelope[0] : 15 + 6 * fold + 8 * bloom;
      const light = sound ? 0.47 + 0.2 * fold + 0.2 * envelope[0] : 0.59 + 0.28 * fold + 0.42 * bloom;
      ctx.globalAlpha = Math.min(1, step * light / (0.89 * radius));
      ctx.drawImage(atlas, source, 0, spriteSize, spriteSize, x - radius, y - radius, radius * 2, radius * 2);
      if (!sound || !taper) continue;
      const a = tau * t;
      const lag = 0.5 + 0.32 * Math.sin(4*a - 3*rotation) + 0.18 * Math.cos(7*a + 2*rotation);
      const energy = envelope[Math.round(7 * lag)] * taper;
      if (energy < 0.01) continue;
      const lobe = 0.52 + 0.25 * Math.sin(5*a - 3*rotation) + 0.16 * Math.cos(9*a + 4*rotation);
      const crest = 0.5 + 0.5 * Math.cos(34*a + 2.7 * Math.sin(7*a + 3*rotation) + 5*rotation);
      const detail = 0.5 + 0.5 * Math.cos(69*a + 3.1 * Math.sin(11*a - 3*rotation) - 7*rotation);
      // Bass expands the underlying cloud; mids and highs lift narrower tips.
      const swell = energy * (0.35 + lobe * sound.low);
      const reach = energy * (5 + lobe * (17 * sound.mid * crest ** 2 + 13 * sound.high * detail ** 2));
      const center = y + direction * (3 * swell + reach * 0.45);
      const half = 7 + 5 * swell + reach * 0.6;
      ctx.globalAlpha = Math.min(0.5, energy * (0.14 + 0.31 * lobe));
      ctx.drawImage(atlas, source, 0, spriteSize, spriteSize, x - 9, center - half, 18, half * 2);
    }
    ctx.globalCompositeOperation = 'destination-out';
    ctx.globalAlpha = 0.78;
    ctx.fill(edge);
  }
  const cadence = new GlowCadence(state);
  let frame = 0, lastDraw = 0, time = 0;
  function animate(now: number) {
    if (cadence.due(now)) {
      const elapsed = (now - lastDraw) / 1000;
      lastDraw = now;
      time += elapsed;
      draw(time, elapsed, false);
    }
    frame = clock.requestAnimationFrame(animate);
  }
  function pause() {
    clock.cancelAnimationFrame(frame);
  }
  return {pause, refresh(bounds, reduced) {
    pause();
    resize(bounds);
    draw(time, 0, reduced);
    if (!reduced) {
      lastDraw = clock.performance.now();
      cadence.reset(lastDraw);
      frame = clock.requestAnimationFrame(animate);
    }
  }};
}
