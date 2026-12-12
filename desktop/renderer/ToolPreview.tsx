// Copyright (c) Meta Platforms, Inc. and affiliates.

import {Fragment, memo, type ReactNode, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore} from 'react';
import {tokenize} from '@astryxdesign/core/CodeBlock';
import {VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {TranscriptActivityPreview} from '../shared/api';
import {paintTerminalRange} from './terminalOutputText';
import {parseTerminalOutput, type TerminalOutput} from './terminalPalette';
import {type PreviewReveal, updatePreviewReveal} from './toolPreviewModel';

// One lexical unit per tick in an ordinary batch. Large batches catch up in
// at most eight ticks, before the next normal transcript poll.
const revealIntervalMs = 42;
const systemMotion = matchMedia('(prefers-reduced-motion: reduce)');
const motionPreference = 'data-omgui-reduce-motion';
const motionListeners = new Set<() => void>();
const notifyMotion = () => { for (const change of motionListeners) change(); };
let motionObserver: MutationObserver | undefined;

function subscribeReducedMotion(change: () => void) {
  motionListeners.add(change);
  if (motionListeners.size === 1) {
    motionObserver = new MutationObserver(notifyMotion);
    motionObserver.observe(document.documentElement, {attributes: true, attributeFilter: [motionPreference]});
    systemMotion.addEventListener('change', notifyMotion);
  }
  return () => {
    motionListeners.delete(change);
    if (!motionListeners.size) {
      motionObserver?.disconnect();
      motionObserver = undefined;
      systemMotion.removeEventListener('change', notifyMotion);
    }
  };
}

function readReducedMotion() {
  const preference = document.documentElement.getAttribute(motionPreference);
  return preference === null ? systemMotion.matches : preference === 'true';
}
const ignoreMotionChanges = () => () => {};
const motionNotUsed = () => false;

function usePreviewText(text: string, animate: boolean, animateInitially: boolean) {
  const [reveal, setReveal] = useState<PreviewReveal>(() => animateInitially
    ? updatePreviewReveal(undefined, text, animate) : {text, animate, end: text.length});
  const next = updatePreviewReveal(reveal, text, animate);
  if (next !== reveal) setReveal(next);

  const {steps, end} = next;
  const playback = useRef<{steps: NonNullable<PreviewReveal['steps']>; started: number}>(null);
  useEffect(() => {
    if (!steps) {
      playback.current = null;
      return;
    }
    // Activity disconnects the timer while hidden. Resume on the same clock
    // instead of replaying chunks the user has already read.
    const running = playback.current?.steps === steps ? playback.current : {steps, started: performance.now()};
    playback.current = running;
    const {started} = running;
    const last = steps.length - 1;
    const tick = () => {
      const elapsed = performance.now() - started;
      const index = Math.min(last, Math.floor(elapsed / revealIntervalMs));
      if (index > 0) setReveal(current => current.steps === steps
        ? {...current, end: steps[index], steps: index === last ? undefined : steps} : current);
      if (index < last) timer = window.setTimeout(tick, Math.max(1, (index + 1) * revealIntervalMs - elapsed));
    };
    let timer: number | undefined;
    tick();
    return () => window.clearTimeout(timer);
  }, [steps]);

  return end;
}

type PreviewMode = 'plain' | 'source' | 'patch' | 'diff';
type TextRange = {start: number; end: number};
interface PreviewRow {
  line: string;
  start: number;
  tone?: 'added' | 'removed';
  sourceStart?: number;
  language?: string;
  changed?: TextRange;
}

function fileLanguage(path: string | undefined) {
  const extension = path && /\.([\w+]+)$/.exec(path)?.[1].toLowerCase();
  switch (extension) {
    case 'cts': case 'mts': return 'ts';
    case 'cjs': case 'mjs': return 'js';
    case 'h': return 'c';
    case 'rs': return 'rust';
    default: return extension || undefined;
  }
}

function patchPath(line: string) {
  return /^\[(.+)#[\da-f]{4}\]\r?$/i.exec(line)?.[1]
    ?? /^\*\*\* (?:Add|Update|Delete) File: ([^\r]+)/.exec(line)?.[1];
}

function patchLanguage(input: string) {
  let language: string | undefined;
  let foundFile = false;
  for (const line of input.split('\n')) {
    const path = patchPath(line);
    if (!path) continue;
    const next = fileLanguage(path);
    if (foundFile && language !== next) return undefined;
    language = next;
    foundFile = true;
  }
  return language;
}

function markReplacement(before: PreviewRow, after: PreviewRow) {
  if (before.sourceStart === undefined || after.sourceStart === undefined) return;
  const oldText = before.line.slice(before.sourceStart);
  const newText = after.line.slice(after.sourceStart);
  if (oldText === newText) return;
  const limit = Math.min(oldText.length, newText.length);
  let prefix = 0;
  while (prefix < limit && oldText[prefix] === newText[prefix]) prefix++;
  if (prefix > 0 && oldText.codePointAt(prefix - 1)! > 0xffff) prefix--;
  let suffix = 0;
  while (prefix + suffix < limit && oldText.at(-1 - suffix) === newText.at(-1 - suffix)) suffix++;
  if (suffix > 0 && oldText.codePointAt(oldText.length - suffix - 1)! > 0xffff) suffix--;
  if (prefix === 0 && suffix === 0) return;
  before.changed = {start: before.sourceStart + prefix, end: before.line.length - suffix};
  after.changed = {start: after.sourceStart + prefix, end: after.line.length - suffix};
}

function previewRows(text: string, mode: PreviewMode, language: string | undefined) {
  const lines = text.split('\n');
  const isDiff = mode === 'patch' || mode === 'diff';
  const unified = isDiff && /^(?:diff --git |@@(?: |$)|--- .*\n\+\+\+ )/m.test(text);
  let start = 0;
  const rows = lines.map((line, index): PreviewRow => {
    const row: PreviewRow = {line, start};
    start += line.length + 1;
    if (mode === 'source') {
      row.sourceStart = 0;
    } else if (isDiff) {
      const oldHeader = line.startsWith('--- ') && lines[index + 1]?.startsWith('+++ ');
      const newHeader = line.startsWith('+++ ') && lines[index - 1]?.startsWith('--- ');
      const path = oldHeader || newHeader ? /^(?:---|\+\+\+) (?:[ab]\/)?([^\t\r]+)/.exec(line)?.[1]
        : mode === 'patch' ? patchPath(line) : undefined;
      if (path && path !== '/dev/null') language = fileLanguage(path);
      const patchDeletion = mode === 'patch' && (/^CUT \d/.test(line) || line.trimEnd() === 'REM' ||
        line.startsWith('*** Delete File: '));
      if (patchDeletion) {
        row.tone = 'removed';
      } else if (!oldHeader && !newHeader) {
        const numbered = mode === 'diff' && !unified ? /^[ +\-] *\d+ /.exec(line) : null;
        if (line.startsWith('+')) row.tone = 'added';
        else if (line.startsWith('-')) row.tone = 'removed';
        if (row.tone || numbered || unified && line.startsWith(' ')) row.sourceStart = numbered?.[0].length ?? 1;
      }
    }
    if (row.sourceStart !== undefined) row.language = language;
    return row;
  });

  if (mode === 'diff') {
    for (let i = 1; i < rows.length; i++) {
      if (rows[i - 1].tone === 'removed' && rows[i].tone === 'added' &&
          rows[i - 2]?.tone !== 'removed') {
        markReplacement(rows[i - 1], rows[i]);
      }
    }
  }
  return rows;
}

const PreviewLine = memo(function PreviewLine({row, length, terminal, past}: {
  row: PreviewRow; length: number; terminal?: TerminalOutput; past: boolean;
}) {
  const {line, tone, sourceStart, language, changed} = row;
  const tokens = useMemo(() => language && sourceStart !== undefined
    ? tokenize(line.slice(sourceStart), language)[0] : undefined, [line, sourceStart, language]);
  const lineClass = past ? 'tool-past-lines' : undefined;
  if (terminal) return <code className={lineClass}>{paintTerminalRange(terminal, row.start, row.start + length)}</code>;
  if (!tokens?.length && !changed) return <code className={lineClass} data-diff={tone}>{line.slice(0, length)}</code>;

  const parts: ReactNode[] = [];
  function append(start: number, end: number, className?: string, diffFragment?: boolean) {
    if (start >= end) return;
    const value = line.slice(start, end);
    parts.push(className || diffFragment
      ? <span key={start} className={className} data-diff-fragment={diffFragment || undefined}>{value}</span> : value);
  }
  function paint(start: number, end: number, type?: string) {
    end = Math.min(end, length);
    const className = type && `astryx-token-${type}`;
    if (changed && changed.start < changed.end && start < changed.end && end > changed.start) {
      append(start, Math.min(end, changed.start), className);
      append(Math.max(start, changed.start), Math.min(end, changed.end), className, true);
      append(Math.max(start, changed.end), end, className);
    } else append(start, end, className);
  }
  let offset = 0;
  if (sourceStart !== undefined && tokens) {
    for (const token of tokens) {
      const start = sourceStart + token.start;
      if (start >= length) break;
      paint(offset, start);
      offset = sourceStart + token.end;
      paint(start, offset, token.type);
    }
  }
  paint(offset, length);
  return <code className={lineClass} data-diff={tone}>{parts}</code>;
});

// A trailing newline or indentation for the next line isn't new output yet.
function latestLineStart(text: string, end: number) {
  while (end && /\s/.test(text[end - 1])) end--;
  return end ? text.lastIndexOf('\n', end - 1) + 1 : -1;
}

const PreviewText = memo(function PreviewText({text, end, label, part, mode, language, terminal, latest}: {
  text: string; end: number; label: string; part: 'input' | 'output'; mode: PreviewMode; language?: string;
  terminal?: TerminalOutput; latest: number;
}) {
  const rows = useMemo(() => previewRows(text, mode, language), [text, mode, language]);
  const lastBreak = end > 0 ? text.lastIndexOf('\n', end - 1) : -1;
  const completed = useMemo(() => {
    const lines = [];
    for (const row of rows) {
      if (row.start > lastBreak) break;
      // Keep the actual separator in the DOM for copying; the code blocks break visually.
      lines.push(<Fragment key={row.start}><PreviewLine row={row} length={row.line.length}
        terminal={terminal} past={row.start < latest} />{'\n'}</Fragment>);
    }
    return lines;
  }, [rows, lastBreak, terminal, latest]);

  if (!end) return null;
  const tail = rows[completed.length];
  return <pre className={`transcript-activity-preview-${part}`} aria-label={label}>
    {completed}
    <PreviewLine key={tail.start} row={tail} length={end - tail.start} terminal={terminal} past={tail.start < latest} />
  </pre>;
});

function StructuredPreview({kind, input, output, path, live, animateInitially, label}: TranscriptActivityPreview & {
  live: boolean; animateInitially: boolean; label: string;
}) {
  const reduceMotion = useSyncExternalStore(live ? subscribeReducedMotion : ignoreMotionChanges,
    live ? readReducedMotion : motionNotUsed);
  const animate = live && !reduceMotion;
  const inputEnd = usePreviewText(input, animate, animateInitially);
  const terminal = useMemo(() => kind === 'command' ? parseTerminalOutput(output) : undefined, [kind, output]);
  const visibleOutput = terminal?.text ?? output;
  const outputEnd = usePreviewText(visibleOutput, animate, animateInitially);
  const language = fileLanguage(path);
  const editPatch = useMemo(() => kind === 'edit' && (!path || /^(?:\*{1,3}(?: |$)|\[[^\n]*#|diff --git |@@|[+-])/m.test(input)),
    [kind, path, input]);
  const showEditOutput = kind === 'edit' && output.length > 0;
  const outputLanguage = useMemo(() => showEditOutput ? language ?? patchLanguage(input) : undefined,
    [showEditOutput, language, input]);
  const latestOutput = latestLineStart(visibleOutput, outputEnd);
  return <>
    <PreviewText text={input} end={inputEnd} label={label} part="input" language={language}
      latest={latestOutput < 0 ? latestLineStart(input, inputEnd) : input.length}
      mode={kind === 'command' ? 'plain' : editPatch ? 'patch' : 'source'} />
    <PreviewText text={visibleOutput} end={outputEnd} label="Tool output" part="output" language={outputLanguage}
      latest={latestOutput} mode={kind === 'edit' ? 'diff' : 'plain'} terminal={terminal?.spans ? terminal : undefined} />
  </>;
}

// Keep wrapped output in two runs, not one React element per line of a large read.
const PlainOutput = memo(function PlainOutput({output}: {output: string}) {
  const terminal = parseTerminalOutput(output);
  const latest = Math.max(0, latestLineStart(terminal.text, terminal.text.length));
  return <pre className="transcript-activity-preview-output tool-wrapped-output">
    {latest > 0 && <Text type="inherit" color="inherit" className="tool-past-lines">{paintTerminalRange(terminal, 0, latest)}</Text>}
    {paintTerminalRange(terminal, latest)}
  </pre>;
});

// Native scrolling holds the reader's position. Only the follow strategy writes
// to the viewport, after layout rather than for every incoming token.
function followTail(element: HTMLElement) {
  element.scrollTop = Number.MAX_SAFE_INTEGER;
}

function ToolViewport({label, live, children}: {label: string; live: boolean; children: ReactNode}) {
  const viewport = useRef<HTMLDivElement>(null);
  const contents = useRef<HTMLDivElement>(null);
  const onResize = useRef(live ? followTail : undefined);
  useLayoutEffect(() => {
    const element = viewport.current!;
    const resize = new ResizeObserver(() => onResize.current?.(element));
    resize.observe(contents.current!);
    resize.observe(element);
    return () => resize.disconnect();
  }, []);

  return <VStack ref={viewport} gap={0} className="transcript-activity-preview" role="region"
    aria-label={label} tabIndex={0} onScroll={event => {
      const {scrollHeight, scrollTop, clientHeight} = event.currentTarget;
      onResize.current = scrollHeight - scrollTop - clientHeight <= 1 ? followTail : undefined;
    }}>
    <VStack ref={contents} gap={0} className="transcript-activity-preview-content">
      {children}
    </VStack>
  </VStack>;
}

const previewLabels = {command: 'Command', edit: 'Changes', write: 'File content', text: 'Tool output'};

export const ToolPreview = memo(function ToolPreview(props: (TranscriptActivityPreview | {kind: 'text'; output: string}) & {
  live: boolean; animateInitially: boolean;
}) {
  const label = previewLabels[props.kind];
  return <ToolViewport label={label} live={props.live}>
    {props.kind === 'text' ? <PlainOutput output={props.output} /> : <StructuredPreview {...props} label={label} />}
  </ToolViewport>;
});
