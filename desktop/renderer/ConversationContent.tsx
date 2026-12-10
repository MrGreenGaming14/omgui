// Copyright (c) Meta Platforms, Inc. and affiliates.

import {createContext, isValidElement, memo, type ReactNode, useContext, useEffect, useId, useLayoutEffect, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {VStack} from '@astryxdesign/core/Layout';
import {Markdown, type MarkdownComponents} from '@astryxdesign/core/Markdown';
import {Text} from '@astryxdesign/core/Text';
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

export const MessageContent = memo(function MessageContent({role, text, sessionId}: {role: string; text: string; sessionId?: string}) {
  if (role === 'assistant') {
    return <SessionContext.Provider value={sessionId}>
      <Markdown headingLevelStart={4} components={markdownComponents}>{text}</Markdown>
    </SessionContext.Provider>;
  }
  if (role === 'tool' || role === 'reasoning') return <Output role={role} text={text} />;
  return <Text as="p" display="block" style={plainStyle}>{text}</Text>;
});
