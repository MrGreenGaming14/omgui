import {useLayoutEffect, useRef} from 'react';
import type {ComposerGlowSettings} from '../shared/preferences';
import {useGlowSettings} from './composerGlowSettings';
import type {VoiceSignal} from './voicePeer';

type State = 'working' | 'voice' | 'waiting';
type Props = {state: Exclude<State, 'voice'> | undefined; voice: VoiceSignal | null};

// Two copies of the spectrum let both long edges sample across the seam.
// The lower edge travels in reverse, meeting the upper one around each side.
function palette(settings: ComposerGlowSettings) {
  const colors = settings.palette === 'custom' ? settings.colors : {
    lime: ['rgb(190 250 93)', 'rgb(94 228 228)', 'rgb(84 165 255)', 'rgb(157 149 255)', 'rgb(207 161 255)', 'rgb(242 207 170)'],
    sunset: ['rgb(195 154 255)', 'rgb(135 183 255)', 'rgb(70 226 208)', 'rgb(255 209 123)', 'rgb(255 161 94)', 'rgb(240 148 190)'],
    white: ['white'],
  }[settings.palette];
  const strip = new OffscreenCanvas(2048, 2);
  const ctx = strip.getContext('2d')!;
  const gradient = ctx.createLinearGradient(0, 0, strip.width, 0);
  for (let i = 0; i <= colors.length * 2; i++) gradient.addColorStop(i / (2 * colors.length), colors[i % colors.length]);
  ctx.fillStyle = gradient;
  ctx.fillRect(0, 0, strip.width, 2);
  return strip;
}

function cloud() {
  const sprite = new OffscreenCanvas(96, 64);
  const ctx = sprite.getContext('2d')!;
  ctx.scale(48, 32);
  const gradient = ctx.createRadialGradient(1, 1, 0, 1, 1, 1);
  gradient.addColorStop(0, 'white');
  gradient.addColorStop(0.38, 'rgb(255 255 255 / 0.62)');
  gradient.addColorStop(0.75, 'rgb(255 255 255 / 0.09)');
  gradient.addColorStop(1, 'transparent');
  ctx.fillStyle = gradient;
  ctx.fillRect(0, 0, 2, 2);
  return sprite;
}

function painter(canvas: HTMLCanvasElement, state: State, settings: ComposerGlowSettings, voice: VoiceSignal | null) {
  const ctx = canvas.getContext('2d')!;
  const strip = palette(settings);
  const sprite = cloud();
  const contour = new OffscreenCanvas(1, 1);
  const ambient = state === 'waiting';
  const flares = Array.from({length: state === 'voice' ? 100 : 14}, (_, i) => ({
    phase: Math.random() * Math.PI * 2, rate: 0.7 + Math.random() * 1.8,
    x: (Math.floor(i / 2) + Math.random()) / (i < 14 ? 7 : 43) % 1,
    width: i < 14 ? 0.08 + Math.random() * 0.13 : 0.012 + Math.random() * 0.032,
    strength: 0.55 + Math.random() * 0.45,
  }));
  let width = 0, height = 0, inset = 0, radius = 0, level = 0;
  let edge: Path2D;
  function resize() {
    const body = canvas.offsetParent!;
    const rect = body.getBoundingClientRect();
    const bounds = canvas.getBoundingClientRect();
    width = rect.width;
    height = rect.height;
    inset = (bounds.width - width) / 2;
    radius = Math.min(parseFloat(getComputedStyle(body).borderTopLeftRadius), width / 2, height / 2);
    // Soft light needs neither device-resolution buffers nor readback.
    const scale = Math.min(0.65, 1024 / bounds.width, 512 / bounds.height);
    canvas.width = Math.ceil(bounds.width * scale);
    canvas.height = Math.ceil(bounds.height * scale);
    ctx.setTransform(canvas.width / bounds.width, 0, 0, canvas.height / bounds.height, 0, 0);
    edge = new Path2D();
    edge.roundRect(inset, inset, width, height, radius);
    // Cache the feathered rounded sides. Only the light above and below
    // the flat edges needs to change shape as the voice spectrum changes.
    contour.width = canvas.width;
    contour.height = canvas.height;
    const base = contour.getContext('2d')!;
    base.setTransform(ctx.getTransform());
    for (let i = 1; i <= 10; i++) {
      base.globalAlpha = 0.14 / i;
      base.lineWidth = 2.2 * i;
      base.stroke(edge);
    }
  }

  function draw(time: number, elapsed: number, reduced: boolean) {
    const sound = reduced ? undefined : voice?.sample(settings.source);
    const target = sound?.level ?? 0;
    level = reduced ? 0 : level + (target - level) * (1 - Math.exp(-elapsed / (target > level ? 0.04 : 0.18)));
    const w = width + inset * 2, h = height + inset * 2;
    ctx.globalCompositeOperation = 'source-over';
    ctx.clearRect(0, 0, w, h);
    ctx.drawImage(contour, 0, 0, w, h);
    const motion = ambient ? time * 0.35 : time;
    const flat = width - 2 * radius;
    for (let i = 0; i < flares.length; i++) {
      const broad = i < 14;
      if (!broad && level < 0.01) break;
      const flare = flares[i];
      const pulse = 0.5 + 0.5 * Math.sin(flare.phase + motion * flare.rate * (broad ? 1 : 3));
      const band = i % 3 === 0 ? sound?.low : i % 3 === 1 ? sound?.mid : sound?.high;
      const energy = Math.min(1, level * (0.35 + 1.05 * (band ?? 0)));
      const spread = broad ? 6 + pulse * 11 + energy * 6 : 5 + energy * (9 + 16 * pulse);
      const size = Math.min(flare.width * flat, flat / 2);
      const travel = broad ? 0.08 : 0.012;
      const location = flare.x + travel * Math.sin(motion * 0.6 + flare.phase);
      const margin = Math.max(0, size - radius);
      const x = inset + radius + Math.max(margin, Math.min(flat - margin, flat * location));
      const y = i % 2 === 0 ? inset : inset + height;
      ctx.globalAlpha = flare.strength * (broad ? 0.1 + 0.49 * pulse + energy * 0.24 : energy * (0.3 + 0.7 * pulse));
      ctx.drawImage(sprite, x - size, y - spread, size * 2, spread * 2);
    }
    // Leave a hint of refracted color inside, away from text and actions.
    ctx.globalCompositeOperation = 'destination-out';
    ctx.globalAlpha = 0.76;
    ctx.fill(edge);
    ctx.globalCompositeOperation = 'source-atop';
    ctx.globalAlpha = 1;
    const offset = (1 - (time / (ambient ? 28 : 7)) % 1) * 1024;
    ctx.drawImage(strip, offset, 0, 512, 2, 0, 0, w, h / 2);
    ctx.save();
    ctx.translate(w, h);
    ctx.rotate(Math.PI);
    ctx.drawImage(strip, offset + 512, 0, 512, 2, 0, 0, w, h / 2);
    ctx.restore();
  }
  return {resize, draw};
}

export function ComposerGlow({state, voice}: Props) {
  const settings = useGlowSettings();
  const mode = voice ? 'voice' : state;
  const active = settings?.glow.enabled && mode && settings.glow[mode] ? mode : undefined;
  const ref = useRef<HTMLCanvasElement>(null);
  useLayoutEffect(() => {
    const canvas = ref.current;
    if (!canvas || !active || !settings) return;
    const doc = canvas.ownerDocument;
    const win = doc.defaultView!;
    const motion = win.matchMedia('(prefers-reduced-motion: reduce)');
    const interval = 1000 / (active === 'waiting' ? 12 : active === 'working' ? 30 : 60);
    let visible = false, frame = 0, last = 0, next = 0, time = 0;
    const paint = painter(canvas, active, settings.glow, voice);
    function animate(now: number) {
      if (now >= next - 1) {
        const delta = (now - last) / 1000;
        time += delta;
        last = now;
        next = Math.max(next + interval, now + interval / 2);
        paint.draw(time, delta, false);
      }
      frame = win.requestAnimationFrame(animate);
    }
    function refresh() {
      win.cancelAnimationFrame(frame);
      if (!visible || doc.hidden || !canvas?.checkVisibility({visibilityProperty: true, contentVisibilityAuto: true})) return;
      const reduced = settings!.reduceMotion ?? motion.matches;
      paint.resize();
      paint.draw(time, 0, reduced);
      if (!reduced) {
        last = win.performance.now();
        next = last + interval;
        frame = win.requestAnimationFrame(animate);
      }
    }
    const intersection = new IntersectionObserver(([entry]) => {
      visible = entry.isIntersecting;
      refresh();
    });
    const size = new ResizeObserver(refresh);
    intersection.observe(canvas);
    size.observe(canvas);
    doc.addEventListener('visibilitychange', refresh);
    motion.addEventListener('change', refresh);
    return () => {
      win.cancelAnimationFrame(frame);
      intersection.disconnect();
      size.disconnect();
      doc.removeEventListener('visibilitychange', refresh);
      motion.removeEventListener('change', refresh);
    };
  }, [active, settings, voice]);
  return active ? <canvas ref={ref} className="composer-glow" data-state={active} aria-hidden="true" /> : null;
}
