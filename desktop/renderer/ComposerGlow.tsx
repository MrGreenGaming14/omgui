import {useLayoutEffect, useRef} from 'react';
import {painter, type GlowState, type GlowUpdate} from './glowPainter';
import {useGlowSettings} from './composerGlowSettings';
import type {VoiceSignal} from './voicePeer';

type Props = {state: Exclude<GlowState, 'voice'> | undefined; voice: VoiceSignal | null};

export function ComposerGlow({state, voice}: Props) {
  const settings = useGlowSettings();
  const mode = voice ? 'voice' : state;
  const active = settings?.glow.enabled && mode && settings.glow[mode] ? mode : undefined;
  const ref = useRef<HTMLCanvasElement>(null);
  const background = active !== undefined && active !== 'voice';
  const worker = useRef<Worker | null>(null);
  useLayoutEffect(() => {
    if (!background) return;
    return () => {
      worker.current?.terminate();
      worker.current = null;
    };
  }, [background]);
  useLayoutEffect(() => {
    const canvas = ref.current;
    if (!canvas || !active || !settings) return;
    const doc = canvas.ownerDocument;
    const win = doc.defaultView!;
    const motion = win.matchMedia('(prefers-reduced-motion: reduce)');
    // Only voice needs a main-thread audio analyser. Text streaming must
    // never be the clock for the working or waiting animation.
    const voicePaint = active === 'voice' ? painter(canvas, active, settings.glow, voice, win) : null;
    let visible = false;
    const refresh = () => {
      if (!visible || doc.hidden || !canvas.checkVisibility({visibilityProperty: true, contentVisibilityAuto: true})) {
        voicePaint?.pause();
        worker.current?.postMessage(null);
        return;
      }
      const body = canvas.offsetParent!;
      const {width: w, height: h} = body.getBoundingClientRect();
      const {width, height} = canvas.getBoundingClientRect();
      const r = Math.min(parseFloat(win.getComputedStyle(body).borderTopLeftRadius), w / 2, h / 2);
      const bounds = {width, height, w, h, r};
      const reduced = settings.reduceMotion ?? motion.matches;
      if (active !== 'voice') {
        const update: GlowUpdate = {state: active, settings: settings.glow, bounds, reduced};
        if (!worker.current) {
          worker.current = new Worker(process.env.NODE_ENV === 'development' ? './composerGlow.worker.ts' : './composerGlow.worker.js',
            {type: 'module'});
          update.canvas = canvas.transferControlToOffscreen();
          worker.current.postMessage(update, [update.canvas]);
        } else worker.current.postMessage(update);
        return;
      }
      voicePaint!.refresh(bounds, reduced);
    };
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
      voicePaint?.pause();
      intersection.disconnect();
      size.disconnect();
      doc.removeEventListener('visibilitychange', refresh);
      motion.removeEventListener('change', refresh);
    };
  }, [active, settings, voice]);
  return active ? <canvas key={background ? 'worker' : 'voice'} ref={ref} className="composer-glow" data-state={active} aria-hidden="true" /> : null;
}
