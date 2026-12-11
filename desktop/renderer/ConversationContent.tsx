// Copyright (c) Meta Platforms, Inc. and affiliates.

import {createContext, isValidElement, memo, type ReactNode, type SVGProps, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Markdown, type MarkdownComponents} from '@astryxdesign/core/Markdown';
import {Text} from '@astryxdesign/core/Text';
import type {TranscriptActivity, TranscriptActivityPreview} from '../shared/api';
import {isPngLink, localPngPath, type LocalPngStatus, referenceName} from '../shared/localPng';
import {ImageInspector} from './ImageInspector';

const SessionContext = createContext<string | undefined>(undefined);
const unavailable = {
  missing: 'File not found in this session folder.',
  unsupported: 'Not a supported PNG, or the image is too large.',
  disallowed: 'Only safe PNG files in this local session folder can be opened.',
};

// A standalone image and a same-file link often mount together. Share only
// outstanding metadata probes, never cached verdicts or image bytes.
const pendingProbes = new Map<string, Promise<LocalPngStatus>>();
function probePng(session: string, target: string, path: string): Promise<LocalPngStatus> {
  const key = `${session}\0${path}`;
  const pending = pendingProbes.get(key);
  if (pending) return pending;
  const request = window.omgui.probeSessionPng(session, target).finally(() => { pendingProbes.delete(key); });
  pendingProbes.set(key, request);
  return request;
}

function ImageReference({session, target, description}: {session: string; target: string; description: string}) {
  const name = referenceName(target) || description || 'Unnamed image';
  const label = description && description !== name ? `${name} — ${description}` : name;
  const path = localPngPath(target);
  const blocked = path === 'unsupported' || path === 'disallowed';
  const [attempt, setAttempt] = useState(0);
  const [result, setResult] = useState<{attempt: number; status: LocalPngStatus}>();
  const retry = useRef<HTMLButtonElement>(null);
  const control = useRef<HTMLSpanElement>(null);
  const moveFocus = useRef(false);
  const status = blocked ? path : result?.status;
  const checking = !blocked && result?.attempt !== attempt;

  useEffect(() => {
    if (blocked) return;
    let cancelled = false;
    function finish(status: LocalPngStatus) {
      if (cancelled) return;
      if (status === 'ready') moveFocus.current = retry.current === document.activeElement;
      setResult({attempt, status});
    }
    void probePng(session, target, path).then(finish, () => finish('disallowed'));
    return () => { cancelled = true; };
  }, [attempt, blocked, path, session, target]);

  useLayoutEffect(() => {
    if (!moveFocus.current) return;
    moveFocus.current = false;
    control.current?.querySelector('button')?.focus();
  }, [status]);

  if (status === 'ready') {
    return <Text as="span" type="inherit" ref={control}>
      <ImageInspector label={`Open ${label}`} alt={description || name}
        load={() => window.omgui.readSessionPng(session, target)} />
    </Text>;
  }
  return <>
    <Text as="span" type="inherit" role="status">{checking
      ? `Checking image: ${label}…`
      : `Image unavailable: ${label}. ${status ? unavailable[status] : ''}`}
    </Text>
    {!blocked && status && <> <Button ref={retry} size="sm" variant="ghost" label={`Retry ${name}`}
      aria-disabled={checking || undefined} onClick={() => { if (!checking) setAttempt(attempt + 1); }} /></>}
  </>;
}

function textLabel(node: ReactNode): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(textLabel).join('');
  return isValidElement<{alt?: string; children?: ReactNode}>(node)
    ? node.props.alt ?? textLabel(node.props.children) : '';
}

// Raw HTML stays text, and these overrides never emit URLs or navigation targets.
const markdownComponents: MarkdownComponents = {
  link: function Link({href, children}) {
    const session = useContext(SessionContext);
    return session && isPngLink(href)
      ? <ImageReference key={`${session}\0${href}`} session={session} target={href} description={textLabel(children).trim()} />
      : <>{children}</>;
  },
  image: function Image({src, alt}) {
    const session = useContext(SessionContext);
    return session
      ? <ImageReference key={`${session}\0${src}`} session={session} target={src} description={alt} />
      : <Text type="inherit">{alt ? `[Image: ${alt}]` : '[Image]'}</Text>;
  },
};

const plainStyle = {whiteSpace: 'pre-wrap', overflowWrap: 'anywhere'} as const;
const outputStyle = {...plainStyle, maxHeight: '18rem', overflow: 'auto'} as const;
const maxPreviewLength = 1_200;
const maxPreviewLines = 12;

function previewEnd(text: string) {
  // Scan only the prefix, even for a very long line with no newline.
  const limit = Math.min(text.length, maxPreviewLength);
  let lines = 1;
  for (let i = 0; i < limit; i++) {
    if (text[i] === '\n' && ++lines > maxPreviewLines) return i;
  }
  if (limit === text.length) return limit;
  const last = text.charCodeAt(limit - 1);
  return last >= 0xd800 && last <= 0xdbff ? limit - 1 : limit;
}

function Output({role, text}: {role: 'tool' | 'reasoning'; text: string}) {
  const id = useId();
  const [expanded, setExpanded] = useState(false);
  const end = previewEnd(text);
  const hasMore = end < text.length;
  const label = role === 'tool' ? 'tool output' : 'reasoning';

  return (
    <VStack gap={2} style={{minWidth: 0}}>
      <Text id={id} as="p" display="block" type={role === 'tool' ? 'code' : 'supporting'}
        tabIndex={expanded && hasMore ? 0 : undefined} style={outputStyle}>
        {hasMore && !expanded ? `${text.slice(0, end)}\n…` : text}
      </Text>
      {hasMore && (
        <Button size="sm" variant="ghost" label={`${expanded ? 'Show less' : 'Show full'} ${label}`}
          aria-expanded={expanded} aria-controls={id} onClick={() => setExpanded(open => !open)} />
      )}
    </VStack>
  );
}

function FileIcon(props: SVGProps<SVGSVGElement>) {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinejoin="round" {...props}>
    <path d="M6 3h8l4 4v14H6z M14 3v5h4 M9 12h6 M9 16h6" />
  </svg>;
}

function TerminalIcon(props: SVGProps<SVGSVGElement>) {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" {...props}>
    <rect x="3" y="5" width="18" height="14" rx="2" />
    <path d="m7 9 3 3-3 3 M13 15h4" />
  </svg>;
}

const activityIcons = {
  file: FileIcon, search: 'search', command: TerminalIcon, agent: 'info', tool: 'wrench', thought: 'moreHorizontal',
} as const;

function formatDuration(ms: number) {
  if (ms < 1000) return `${ms}ms`;
  const seconds = Math.floor(ms / 1000);
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ${seconds % 60}s`;
  return `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
}

function useActivityDuration({status, durationMs, preview}: TranscriptActivity, working: boolean) {
  const active = working && (status === 'running' || status === 'streaming');
  const startedAt = active && durationMs === null ? preview?.startedAt : undefined;
  const [clock, setClock] = useState<{startedAt: number; ms: number}>();
  useEffect(() => {
    if (startedAt === undefined) return;
    const start = startedAt;
    let timer: number;
    function tick() {
      const age = Math.max(0, Date.now() - start);
      setClock({startedAt: start, ms: Math.floor(age / 1000) * 1000});
      timer = window.setTimeout(tick, 1000 - age % 1000);
    }
    tick();
    return () => window.clearTimeout(timer);
  }, [startedAt]);

  if (durationMs !== null) return formatDuration(durationMs);
  return clock && clock.startedAt === startedAt ? formatDuration(clock.ms) : null;
}

function PreviewText({text, label, part, diff}: {
  text: string; label: string; part: 'input' | 'output'; diff: boolean;
}) {
  const ref = useRef<HTMLPreElement>(null);
  const follows = useRef(true);
  useLayoutEffect(() => {
    const element = ref.current;
    if (element && follows.current) element.scrollTop = element.scrollHeight;
  }, [text]);
  const content = useMemo(() => {
    if (!diff) return text;
    return text.split('\n').map((line, index) => {
      const tone = line.startsWith('+') && !line.startsWith('+++ ') ? 'added'
        : line.startsWith('-') && !line.startsWith('--- ') ? 'removed' : undefined;
      return <code key={index} data-diff={tone}>{index === 0 ? line : `\n${line}`}</code>;
    });
  }, [diff, text]);

  return <pre ref={ref} className={`transcript-activity-preview-${part}`} aria-label={label} role="region"
    tabIndex={0} onScroll={event => {
      const {scrollHeight, scrollTop, clientHeight} = event.currentTarget;
      follows.current = scrollHeight - scrollTop - clientHeight <= 1;
    }}>{content}</pre>;
}

const ToolPreview = memo(function ToolPreview({kind, input, output}: TranscriptActivityPreview) {
  const label = kind === 'command' ? 'Command' : kind === 'edit' ? 'Changes' : 'File content';
  return <VStack gap={1} className="transcript-activity-preview">
    {input && <PreviewText text={input} label={label} part="input" diff={kind === 'edit'} />}
    {output && <PreviewText text={output} label="Tool output" part="output" diff={kind === 'edit'} />}
  </VStack>;
});

function ActivityRow({activity, text, autoExpandPreview, working}: {
  activity: TranscriptActivity; text: string; autoExpandPreview: boolean; working: boolean;
}) {
  const {kind, label, status, preview} = activity;
  const id = useId();
  const [manualExpansion, setManualExpansion] = useState<boolean>();
  const expanded = manualExpansion ?? Boolean(autoExpandPreview && preview);
  const statusText = status === 'running' ? 'running…' : status === 'streaming' && preview ? 'streaming…'
    : status === 'error' ? 'failed'
    : status === 'pending' || status === 'cancelled' || status === 'done' && (kind === 'command' || kind === 'agent')
    ? status : null;
  const duration = useActivityDuration(activity, working);

  return <VStack gap={1} className="transcript-activity" data-kind={kind} data-status={status ?? undefined}
    data-preview-kind={preview?.kind}>
    <Button size="sm" variant="ghost" className="transcript-activity-trigger"
      label={statusText ? `${label} · ${statusText}${duration ? ` · ${duration}` : ''}` : duration ? `${label} · ${duration}` : label}
      aria-expanded={expanded} aria-controls={id} onClick={() => setManualExpansion(!expanded)}
      icon={<Icon icon={activityIcons[kind]} color={status === 'error' ? 'error' : 'secondary'} size="sm" />}
      endContent={<HStack as="span" gap={2} vAlign="center">
        {statusText && <Text type="supporting" color="secondary" className="transcript-activity-status">{statusText}</Text>}
        {duration && <Text type="supporting" color="secondary" className="transcript-activity-duration"
          hasTabularNumbers>{duration}</Text>}
        <Icon icon={expanded ? 'chevronDown' : 'chevronRight'} size="xsm" color="secondary" />
      </HStack>}>
      <Text type="supporting" color="secondary">{label}</Text>
    </Button>
    <section id={id} hidden={!expanded} className="transcript-activity-detail" aria-label={`${label} details`}>
      {expanded && (preview ? <ToolPreview {...preview} /> : <Output role={kind === 'thought' ? 'reasoning' : 'tool'} text={text} />)}
    </section>
  </VStack>;
}

export const MessageContent = memo(function MessageContent({role, text, sessionId, activity, autoExpandPreview = false, working = false}: {
  role: string; text: string; sessionId?: string; activity?: TranscriptActivity; autoExpandPreview?: boolean; working?: boolean;
}) {
  if (role === 'assistant') {
    return <SessionContext.Provider value={sessionId}>
      <Markdown headingLevelStart={4} components={markdownComponents}>{text}</Markdown>
    </SessionContext.Provider>;
  }
  if (activity) return <ActivityRow activity={activity} text={text} autoExpandPreview={autoExpandPreview} working={working} />;
  return <Text as="p" display="block" style={plainStyle}>{text}</Text>;
});
