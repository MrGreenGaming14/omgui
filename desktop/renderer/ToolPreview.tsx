// Copyright (c) Meta Platforms, Inc. and affiliates.

import {Fragment, memo, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore} from 'react';
import {VStack} from '@astryxdesign/core/Layout';
import type {TranscriptActivityPreview} from '../shared/api';
import {type PreviewReveal, updatePreviewReveal} from './toolPreviewModel';

// One lexical unit per tick in an ordinary batch. Large batches catch up in
// at most eight ticks, before the next normal transcript poll.
const revealIntervalMs = 42;
const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');

function subscribeReducedMotion(change: () => void) {
  reducedMotion.addEventListener('change', change);
  return () => reducedMotion.removeEventListener('change', change);
}

function readReducedMotion() {
  return reducedMotion.matches;
}

function usePreviewText(text: string, animate: boolean, animateInitially: boolean) {
  const [reveal, setReveal] = useState<PreviewReveal>(() => animateInitially
    ? updatePreviewReveal(undefined, text, animate) : {text, animate, end: text.length});
  const next = updatePreviewReveal(reveal, text, animate);
  if (next !== reveal) setReveal(next);

  const {steps, end} = next;
  useEffect(() => {
    if (!steps) return;
    const started = performance.now();
    const last = steps.length - 1;
    const tick = () => {
      const elapsed = performance.now() - started;
      const index = Math.min(last, Math.floor(elapsed / revealIntervalMs));
      if (index > 0) setReveal(current => current.steps === steps
        ? {...current, end: steps[index], steps: index === last ? undefined : steps} : current);
      if (index < last) timer = window.setTimeout(tick, Math.max(1, (index + 1) * revealIntervalMs - elapsed));
    };
    let timer = window.setTimeout(tick, revealIntervalMs);
    return () => window.clearTimeout(timer);
  }, [steps]);

  return end === text.length ? text : text.slice(0, end);
}

function PreviewLine({line, diff, patchInput}: {line: string; diff: boolean; patchInput: boolean}) {
  const tone = !diff ? undefined : line.startsWith('+') && !line.startsWith('+++ ') ? 'added'
    : (line.startsWith('-') && !line.startsWith('--- ')) ||
      (patchInput && (/^CUT \d/.test(line) || line === 'REM' || line.startsWith('*** Delete File: '))) ? 'removed' : undefined;
  return <code data-diff={tone}>{line}</code>;
}

function PreviewText({text, label, part, diff, live, animate, animateInitially}: {
  text: string; label: string; part: 'input' | 'output'; diff: boolean;
  live: boolean; animate: boolean; animateInitially: boolean;
}) {
  const shown = usePreviewText(text, animate, animateInitially);
  const ref = useRef<HTMLPreElement>(null);
  const follows = useRef(live);
  useLayoutEffect(() => {
    const element = ref.current;
    if (element && follows.current) element.scrollTop = element.scrollHeight;
  }, [shown]);

  const lastBreak = shown.lastIndexOf('\n');
  const completed = lastBreak < 0 ? undefined : shown.slice(0, lastBreak);
  const lines = useMemo(() => completed?.split('\n').map((line, index) => (
    // Keep the actual separator in the DOM for copying; the code blocks break visually.
    <Fragment key={index}><PreviewLine line={line} diff={diff} patchInput={part === 'input'} />{'\n'}</Fragment>
  )), [completed, diff, part]);

  if (!text) return null;
  return <pre ref={ref} className={`transcript-activity-preview-${part}`} aria-label={label} role="region"
    tabIndex={0} onScroll={event => {
      const {scrollHeight, scrollTop, clientHeight} = event.currentTarget;
      follows.current = scrollHeight - scrollTop - clientHeight <= 1;
    }}>{lines}<PreviewLine line={shown.slice(lastBreak + 1)} diff={diff} patchInput={part === 'input'} /></pre>;
}

export const ToolPreview = memo(function ToolPreview({kind, input, output, live, animateInitially}: TranscriptActivityPreview & {
  live: boolean; animateInitially: boolean;
}) {
  const label = kind === 'command' ? 'Command' : kind === 'edit' ? 'Changes' : 'File content';
  const reduceMotion = useSyncExternalStore(subscribeReducedMotion, readReducedMotion);
  const animate = live && !reduceMotion;
  return <VStack gap={0} className="transcript-activity-preview">
    <PreviewText text={input} label={label} part="input" diff={kind === 'edit'} live={live}
      animate={animate} animateInitially={animateInitially} />
    <PreviewText text={output} label="Tool output" part="output" diff={kind === 'edit'} live={live}
      animate={animate} animateInitially={animateInitially} />
  </VStack>;
});
