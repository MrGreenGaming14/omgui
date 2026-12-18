import {painter, type GlowPainter, type GlowUpdate} from './glowPainter';

let canvas: OffscreenCanvas;
let paint: GlowPainter;
let previous: GlowUpdate | undefined;

self.onmessage = ({data}: MessageEvent<GlowUpdate | null>) => {
  if (!data) {
    paint?.pause();
    return;
  }
  const {settings, state, bounds, reduced} = data;
  if (data.canvas) canvas = data.canvas;
  const before = previous?.settings;
  if (!before || previous?.state !== state || before.palette !== settings.palette ||
      (settings.palette === 'custom' && settings.colors.some((color, i) => color !== before.colors[i]))) {
    paint?.pause();
    paint = painter(canvas.getContext('2d')!, {state, settings, voice: null, clock: self});
  }
  previous = data;
  paint.refresh(bounds, reduced);
  if (data.canvas) self.postMessage('ready');
};
