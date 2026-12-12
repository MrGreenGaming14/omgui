import {painter, type GlowPainter, type GlowUpdate} from './glowPainter';

// The transferred canvas presents directly to Chromium; no frame bitmaps
// or animation ticks cross the renderer's main thread.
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
    paint = painter(canvas, state, settings, null, self);
  }
  previous = data;
  paint.refresh(bounds, reduced);
};
