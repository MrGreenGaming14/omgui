import {useLayoutEffect, useRef, useState} from 'react';
import {painter, type GlowState, type GlowUpdate} from './glowPainter';
import type {VoiceSignal} from '../shared/api';
import {useSlots as useSettings} from './slots';

type Props = {state: Exclude<GlowState, 'voice'> | undefined; voice: VoiceSignal | null};

export function ComposerGlow({state, voice}: Props) {
  const {useGlowSettings} = useSettings();
  const settings = useGlowSettings();
  const mode = voice ? 'voice' : state;
  const active = settings?.glow.enabled && mode && settings.glow[mode] ? mode : undefined;
  const [retained, setRetained] = useState<GlowState | undefined>(active);
  const shown = active ?? (retained && settings?.glow.enabled && settings.glow[retained] ? retained : undefined);
  if (shown !== retained) setRetained(shown);
  const ref = useRef<HTMLCanvasElement>(null);
  const background = shown !== undefined && shown !== 'voice';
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
    if (!canvas || !settings) return;
    const doc = canvas.ownerDocument;
    const win = doc.defaultView!;
    const motion = win.matchMedia('(prefers-reduced-motion: reduce)');
    if (!active) {
      const fade = canvas.getAnimations().find(a => 'transitionProperty' in a && a.transitionProperty === 'opacity');
      const finish = () => setRetained(undefined);
      if (!fade || doc.hidden || (settings.reduceMotion ?? motion.matches)) return finish();
      fade.onfinish = fade.oncancel = finish;
      doc.addEventListener('visibilitychange', finish);
      if (settings.reduceMotion === null) motion.addEventListener('change', finish);
      return () => {
        fade.onfinish = fade.oncancel = null;
        doc.removeEventListener('visibilitychange', finish);
        motion.removeEventListener('change', finish);
      };
    }
    const voicePaint = active === 'voice'
      ? painter(canvas.getContext('2d')!, {state: active, settings: settings.glow, voice, clock: win}) : null;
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
      canvas.dataset.reduced = String(reduced);
      if (active !== 'voice') {
        const update: GlowUpdate = {state: active, settings: settings.glow, bounds, reduced};
        if (!worker.current) {
          worker.current = new Worker(process.env.NODE_ENV === 'development'
            ? '/features/composer/renderer/composerGlow.worker.ts' : './composerGlow.worker.js', {type: 'module'});
          worker.current.addEventListener('message', ({data}) => {
            if (data === 'ready') canvas.dataset.ready = 'true';
          });
          update.canvas = canvas.transferControlToOffscreen();
          worker.current.postMessage(update, [update.canvas]);
        } else worker.current.postMessage(update);
        return;
      }
      voicePaint!.refresh(bounds, reduced);
      canvas.dataset.ready = 'true';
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
      worker.current?.postMessage(null);
      intersection.disconnect();
      size.disconnect();
      doc.removeEventListener('visibilitychange', refresh);
      motion.removeEventListener('change', refresh);
    };
  }, [active, settings, voice]);
  return shown ? <canvas key={background ? 'worker' : 'voice'} ref={ref} className="composer-glow"
    data-state={shown} data-exiting={!active || undefined} aria-hidden="true" /> : null;
}
