// Copyright (c) Meta Platforms, Inc. and affiliates.

import {createContext, isValidElement, memo, type ReactNode, type SVGProps, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Collapsible} from '@astryxdesign/core/Collapsible';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Link} from '@astryxdesign/core/Link';
import {createIncrementalState, Markdown, parseMarkdownIncremental, type MarkdownComponents} from '@astryxdesign/core/Markdown';
import {createMarkdownFenceTransform, createMarkdownPlugin, type MarkdownExtensionNode} from '@astryxdesign/core/Markdown/plugins';
import {Text} from '@astryxdesign/core/Text';
import Temml from 'temml';
import type {TranscriptActivity} from '../shared/api';
import {isRasterLink, localImagePath, type LocalImageStatus, referenceName} from '../shared/localImage';
import {parseTranscriptFileLink} from '../shared/transcriptFileLink';
import {FullOutputAction} from './FullOutputAction';
import {ImageInspector} from './ImageInspector';
import {MermaidPreview} from './MermaidPreview';
import {groupPreviews, isSettledPreview, mayGroupPreviews, type PreviewItem} from './previewGalleryModel';
import {SurfaceReference} from './SurfacePreviews';
import {surfaceTarget} from './surfaceTarget';
import {ProjectFileLink} from './ProjectFileLink';
import {ToolPreview} from './ToolPreview';
import {filePreviewLineCounts} from './toolPreviewModel';
import {createTranscriptFootnotes} from './transcriptFootnoteModel';
import {jamNoticeLabel} from './transcriptModel';

const SessionContext = createContext<string | undefined>(undefined);
const FootnoteScopeContext = createContext('');
const unavailable = {
  missing: 'File not found in this session folder.',
  unsupported: 'Only still PNG, JPEG, and WebP images within the size limit can be previewed.',
  disallowed: 'Only safe images in this local session folder can be opened.',
};

// A standalone image and a same-file link often mount together. Share only
// outstanding metadata probes, never cached verdicts or image bytes.
const pendingProbes = new Map<string, Promise<LocalImageStatus>>();
function probeImage(session: string, target: string, path: string): Promise<LocalImageStatus> {
  const key = `${session}\0${path}`;
  const pending = pendingProbes.get(key);
  if (pending) return pending;
  const request = window.omgui.probeSessionImage(session, target).finally(() => { pendingProbes.delete(key); });
  pendingProbes.set(key, request);
  return request;
}

function ImageReference({session, target, description}: {session: string; target: string; description: string}) {
  const name = referenceName(target) || description || 'Unnamed image';
  const label = description && description !== name ? `${name} — ${description}` : name;
  const path = localImagePath(target, navigator.platform.startsWith('Win'));
  const blocked = path === 'unsupported' || path === 'disallowed';
  const [attempt, setAttempt] = useState(0);
  const [result, setResult] = useState<{attempt: number; status: LocalImageStatus}>();
  const retry = useRef<HTMLButtonElement>(null);
  const control = useRef<HTMLSpanElement>(null);
  const moveFocus = useRef(false);
  const status = blocked ? path : result?.status;
  const checking = !blocked && result?.attempt !== attempt;

  useEffect(() => {
    if (blocked) return;
    let cancelled = false;
    function finish(status: LocalImageStatus) {
      if (cancelled) return;
      if (status === 'ready') moveFocus.current = retry.current === document.activeElement;
      setResult({attempt, status});
    }
    void probeImage(session, target, path).then(finish, () => finish('disallowed'));
    return () => { cancelled = true; };
  }, [attempt, blocked, path, session, target]);

  useLayoutEffect(() => {
    if (!moveFocus.current) return;
    moveFocus.current = false;
    control.current?.querySelector('button')?.focus();
  }, [status]);

  if (status === 'ready') {
    return <Text as="span" type="inherit" ref={control}>
      <SurfaceReference session={session} target={{kind: 'file', value: path}} description={description}
        fallback={<ImageInspector label={`Open ${label}`} alt={description || name}
          load={() => window.omgui.readSessionImage(session, target)} />} />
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

function containsImage(node: ReactNode): boolean {
  if (Array.isArray(node)) return node.some(containsImage);
  return isValidElement<{children?: ReactNode}>(node)
    && (node.type === markdownComponents.image || containsImage(node.props.children));
}

const maxMathLength = 4_096;

function TranscriptMath({value, display}: {value: string; display: 'inline' | 'block'}) {
  const ref = useRef<HTMLElement>(null);

  useLayoutEffect(() => {
    const node = ref.current;
    if (!node) return;
    const delimiter = display === 'block' ? '$$' : '$';
    const source = `${delimiter}${value}${delimiter}`;
    let rendered = false;
    if (value.length <= maxMathLength) {
      try {
        Temml.render(value, node, {
          displayMode: display === 'block',
          trust: false,
          throwOnError: true,
          maxExpand: 500,
          maxSize: [20, 200],
        });
        const math = node.firstElementChild;
        // Equation references can produce links even without trust.
        rendered = math?.namespaceURI === 'http://www.w3.org/1998/Math/MathML'
          && math.localName === 'math' && !math.querySelector('a');
      } catch (error) {
        if (!(error instanceof Temml.ParseError || error instanceof RangeError)) throw error;
      }
    }

    if (rendered) {
      node.dataset.transcriptMath = source;
      node.style.userSelect = 'all';
      node.style.whiteSpace = '';
    } else {
      delete node.dataset.transcriptMath;
      node.style.userSelect = '';
      node.style.whiteSpace = 'pre-wrap';
      node.textContent = source;
    }
  }, [display, value]);

  // Temml owns the wrapper's contents, so React leaves it empty.
  return <Text as="span" type="inherit" color="inherit" display={display} ref={ref}>{null}</Text>;
}

// Raw HTML stays text, and these overrides never emit URLs or navigation targets.
const markdownComponents: MarkdownComponents = {
  math: TranscriptMath,
  link: function Link({href, children}) {
    const session = useContext(SessionContext);
    if (session && !containsImage(children)) {
      const target = surfaceTarget(href);
      if (target) {
        const path = target.kind === 'file' && parseTranscriptFileLink(href);
        return <SurfaceReference key={`${session}\0${href}`} session={session} target={target} description={textLabel(children).trim()}
          fallback={path ? <ProjectFileLink session={session} path={path}>{children}</ProjectFileLink> : children} />;
      }
    }
    if (session && isRasterLink(href)) {
      return <ImageReference key={`${session}\0${href}`} session={session} target={href} description={textLabel(children).trim()} />;
    }
    if (session) {
      const path = parseTranscriptFileLink(href);
      // An image child can render its own button; don't nest it in another one.
      if (path && !containsImage(children)) {
        return <ProjectFileLink key={`${session}\0${href}`} session={session} path={path}>{children}</ProjectFileLink>;
      }
    }
    return <>{children}</>;
  },
  image: function Image({src, alt}) {
    const session = useContext(SessionContext);
    const target = surfaceTarget(src);
    if (session && target && target.kind !== 'url') {
      return <SurfaceReference key={`${session}\0${src}`} session={session} target={target} description={alt}
        fallback={<ImageReference session={session} target={src} description={alt} />} />;
    }
    return session
      ? <ImageReference key={`${session}\0${src}`} session={session} target={src} description={alt} />
      : <Text type="inherit">{alt ? `[Image: ${alt}]` : '[Image]'}</Text>;
  },
};

type Gallery = MarkdownExtensionNode<'surfaces', 'gallery', PreviewItem[], 'block'>;

// Collect runs of adjacent blocks made entirely of previews and separators,
// whether one paragraph or several. Prose, headings, lists, nested links,
// code, footnotes and ordinary or remote links retain Astryx's rendering.
const galleries = [createMarkdownPlugin<'surfaces', Gallery>({
  name: 'surfaces', apiVersion: 1,
  transform(document) {
    const children = groupPreviews(document.children, navigator.platform.startsWith('Win'),
      (data): Gallery => ({type: 'extension', plugin: 'surfaces', name: 'gallery', display: 'block', data}));
    return children ? {...document, children} : document;
  },
  renderers: {gallery: {
    render: ({node}) => {
      const Image = markdownComponents.image!;
      const Link = markdownComponents.link!;
      return <Text as="span" type="inherit" className="surface-preview-gallery">
        {node.data.map(({url, label, image}, index) => <Text as="span" type="inherit" className="surface-preview-item" key={`${index}:${url}`}>
          {image ? <Image src={url} alt={label} /> : <Link href={url}>{label}</Link>}
        </Text>)}
      </Text>;
    },
    toText: node => node.data.map(item => item.label).join('\n'),
  }},
})];

type MermaidFence = MarkdownExtensionNode<'mermaid', 'diagram', string, 'block'>;

const mermaidFenceTransform = createMarkdownFenceTransform<readonly ['mermaid'], MermaidFence>({
  languages: ['mermaid'],
  createNode: ({code}) => ({type: 'extension', plugin: 'mermaid', name: 'diagram', display: 'block', data: code}),
});

const mermaidPlugins = [createMarkdownPlugin<'mermaid', MermaidFence>({
  name: 'mermaid',
  apiVersion: 1,
  // Astryx's transform fast path looks for a language immediately after the
  // fence marker. The Markdown parser also accepts whitespace before it.
  transform: (document, context) => mermaidFenceTransform(document, context),
  renderers: {
    diagram: {
      render: ({node}) => <MermaidPreview key={node.data} source={node.data} />,
      toText: node => node.data,
    },
  },
})];

const mermaidFence = /(?:```|~~~)\s*mermaid(?=\s|$)/;

const plainStyle = {whiteSpace: 'pre-wrap', overflowWrap: 'anywhere'} as const;
const footnoteReferenceStyle = {verticalAlign: 'super'} as const;
const footnoteStyle = {borderInlineStart: 'thin solid var(--color-border)', scrollMarginBlockStart: 'var(--spacing-2)'};

function useFootnoteTargetId(number: number) {
  return `${useContext(FootnoteScopeContext)}-footnote-${number}`;
}

function FootnoteReference({number}: {number: number}) {
  const id = useFootnoteTargetId(number);
  // Without an href, Link is a native button: it supports Enter and Space
  // without exposing a navigation target.
  return <Link label={`Footnote ${number}`} aria-controls={id} type="inherit" size="xsm" hasUnderline
    style={footnoteReferenceStyle} onClick={event => {
      const note = event.currentTarget.ownerDocument.getElementById(id);
      if (!note) return;
      note.focus({preventScroll: true});
      note.scrollIntoView({block: 'start', inline: 'nearest'});
    }}>{number}</Link>;
}

function FootnoteNote({number, content}: {number: number; content: string}) {
  const id = useFootnoteTargetId(number);
  return <HStack as="aside" role="doc-footnote" id={id} aria-label={`Footnote ${number}`} tabIndex={-1}
    gap={2} align="start" paddingInlineStart={2} style={footnoteStyle}>
    <Text color="secondary" weight="semibold" aria-hidden="true">{number}.</Text>
    <Markdown density="compact" headingLevelStart={4} components={markdownComponents}
      plugins={mermaidFence.test(content) ? mermaidPlugins : undefined}>{content}</Markdown>
  </HStack>;
}

const footnotePlugins = [createTranscriptFootnotes({
  reference: {
    render: ({node: {source, data: {label, number}}}) => number === undefined
      ? source ?? `[^${label}]` : <FootnoteReference number={number} />,
    toText: ({source, data: {label}}) => source ?? `[^${label}]`,
  },
  note: {
    render: ({node: {source, data: {number, content}}}) => number === undefined
      ? <Text as="p" display="block" style={plainStyle}>{source ?? content}</Text>
      : <FootnoteNote number={number} content={content} />,
    toText: ({source, data: {content}}) => source ?? content,
  },
})] as const;
const footnoteAndMermaidPlugins = [...footnotePlugins, ...mermaidPlugins];
const galleryMermaid = [...galleries, ...mermaidPlugins];
const galleryNotes = [...galleries, ...footnotePlugins];
const galleryBoth = [...galleries, ...footnoteAndMermaidPlugins];
function messagePlugins(text: string, session: boolean, notes = false) {
  const mermaid = mermaidFence.test(text);
  // Without a session nothing previews, so text-only rendering stays ungrouped.
  if (session && mayGroupPreviews(text)) {
    return notes ? (mermaid ? galleryBoth : galleryNotes) : (mermaid ? galleryMermaid : galleries);
  }
  return notes ? (mermaid ? footnoteAndMermaidPlugins : footnotePlugins) : (mermaid ? mermaidPlugins : undefined);
}

const MarkdownSection = memo(function MarkdownSection({text}: {text: string}) {
  const session = Boolean(useContext(SessionContext));
  return <Markdown headingLevelStart={4} components={markdownComponents}
    plugins={messagePlugins(text, session)}>{text}</Markdown>;
});

// The Markdown component's animated reveal starts at character zero, even
// when resuming a long response. Use its incremental parser for boundaries
// instead, keeping settled sections mounted and rendering the tail at once.
function StreamingMarkdown({text, sessionId}: {text: string; sessionId?: string}) {
  const [parser] = useState(() => createIncrementalState<true>());
  const completeLines = text.slice(0, text.lastIndexOf('\n') + 1);
  const sections = useMemo(() => {
    parseMarkdownIncremental(completeLines, parser, {math: true, sourceRanges: true});
    const settled = parser.settledBlocks;
    const windows = navigator.platform.startsWith('Win');
    const parts: ReactNode[] = [];
    let start = 0;
    // Leave the last block with the tail: consecutive list items may merge.
    for (let i = 1; i < settled.length; i++) {
      const end = settled[i].range?.start;
      if (end === undefined || end - start < 1024) continue;
      // Adjacent previews share one gallery, so keep them in one section.
      if (isSettledPreview(settled[i - 1], windows) && isSettledPreview(settled[i], windows)) continue;
      parts.push(<MarkdownSection key={start} text={completeLines.slice(start, end)} />);
      start = end;
    }
    return {parts, start};
  }, [completeLines, parser]);
  return <SessionContext.Provider value={sessionId}>
    <VStack gap={3} data-transcript-message="">
      {sections.parts}
      <MarkdownSection key={sections.start} text={text.slice(sections.start)} />
    </VStack>
  </SessionContext.Provider>;
}

function AssistantMarkdown({text, sessionId}: {text: string; sessionId?: string}) {
  const scope = useId();
  const footnotes = text.includes('[^');
  const plugins = messagePlugins(text, Boolean(sessionId), footnotes);
  return <SessionContext.Provider value={sessionId}>
    <FootnoteScopeContext.Provider value={scope}>
      <Markdown headingLevelStart={4} components={markdownComponents} data-transcript-message="" plugins={plugins}>
        {text}
      </Markdown>
    </FootnoteScopeContext.Provider>
  </SessionContext.Provider>;
}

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

function Reasoning({text, full}: {text: string; full: boolean}) {
  const id = useId();
  // Manual toggles outlive the mode default, like activity rows.
  const [manual, setManual] = useState<boolean>();
  const expanded = manual ?? full;
  const end = previewEnd(text);
  const hasMore = end < text.length;
  const cropped = hasMore && !expanded;

  return (
    <VStack gap={2} style={{minWidth: 0}}>
      <Text id={id} as="p" display="block" type="supporting" data-transcript-message=""
        tabIndex={expanded && hasMore ? 0 : undefined} style={expanded && full ? plainStyle : outputStyle}>
        {cropped ? text.slice(0, end) : text}
        {cropped && '\n…'}
      </Text>
      {hasMore && (
        <Button size="sm" variant="ghost" label={`${expanded ? 'Show less' : 'Show full'} reasoning`}
          aria-expanded={expanded} aria-controls={id} onClick={() => setManual(!expanded)} />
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

const countTitles = {
  write: 'Lines in the write content',
  request: 'Line changes requested by the edit',
  diff: 'Line changes shown in the tool output',
};

function formatDuration(ms: number) {
  if (ms < 1000) return `${ms}ms`;
  const seconds = Math.floor(ms / 1000);
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ${seconds % 60}s`;
  return `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
}

function useActivityDuration({status, durationMs, preview}: TranscriptActivity, active: boolean, commandFooter: boolean) {
  const startedAt = active && durationMs === null ? preview?.startedAt : undefined;
  const [clock, setClock] = useState<{startedAt: number; ms: number}>();
  useEffect(() => {
    if (startedAt === undefined) return;
    const start = startedAt;
    const interval = commandFooter ? 100 : 1000;
    let timer: number;
    function tick() {
      const age = Math.max(0, Date.now() - start);
      setClock({startedAt: start, ms: age - age % interval});
      timer = window.setTimeout(tick, interval - age % interval);
    }
    tick();
    return () => window.clearTimeout(timer);
  }, [startedAt, commandFooter]);

  if (status === 'awaiting-approval' || status === 'denied') return null;
  const elapsed = durationMs ?? (clock && clock.startedAt === startedAt ? clock.ms : null);
  if (elapsed === null) return null;
  return commandFooter && elapsed < 60_000 ? `${(Math.floor(elapsed / 100) / 10).toFixed(1)}s` : formatDuration(elapsed);
}

function ActivityRow({activity, text, sessionId, autoExpandPreview, fullActivity, working}: {
  activity: TranscriptActivity; text: string; sessionId?: string; autoExpandPreview: boolean; fullActivity: boolean; working: boolean;
}) {
  const {kind, label, status, preview} = activity;
  const id = useId();
  const [manualExpansion, setManualExpansion] = useState<boolean>();
  const expanded = manualExpansion ?? autoExpandPreview;
  const active = working && kind !== 'thought' && (status === 'running' || status === 'streaming');
  const live = active || (working && status === 'pending');
  const statusText = status === 'awaiting-approval' ? 'Awaiting approval'
    : status === 'denied' ? 'Denied — not run'
    : status === 'running' || (status === 'streaming' && kind !== 'thought') ? status
    : status === 'error' ? 'failed'
    : status === 'pending' || status === 'cancelled' || status === 'done' && (kind === 'command' || kind === 'agent')
    ? status : null;
  const commandFooter = expanded && preview?.kind === 'command';
  const duration = useActivityDuration(activity, active, commandFooter);
  const headerDuration = !commandFooter && duration;
  const filePreview = expanded && preview?.path && preview.kind !== 'command' ? preview : undefined;
  const counts = filePreview && filePreviewLineCounts(filePreview, status);

  return <VStack gap={1} className="transcript-activity" data-kind={kind} data-status={status ?? undefined}
    data-preview-kind={preview?.kind}>
    <Button size="sm" variant="ghost" className="transcript-activity-trigger"
      label={[label, statusText, headerDuration].filter(Boolean).join(' · ')}
      aria-expanded={expanded} aria-controls={id} onClick={() => setManualExpansion(!expanded)}
      icon={<Icon icon={activityIcons[kind]} color={status === 'error' ? 'error' : 'secondary'} size="sm" />}
      endContent={<HStack as="span" gap={2} vAlign="center">
        {statusText && <Text type="supporting" color="secondary" className="transcript-activity-status"
          data-active={active || undefined}>{statusText}</Text>}
        {headerDuration && <Text type="supporting" color="secondary" className="transcript-activity-duration"
          hasTabularNumbers>{headerDuration}</Text>}
        <Icon icon={expanded ? 'chevronDown' : 'chevronRight'} size="xsm" color="secondary" />
      </HStack>}>
      <Text type="supporting" color="secondary">{label}</Text>
    </Button>
    <section id={id} hidden={!expanded} className="transcript-activity-detail" aria-label={`${label} details`}
      data-transcript-message={expanded && kind !== 'thought' ? '' : undefined}>
      {filePreview && <header className="transcript-file-header">
        <Icon icon={FileIcon} size="xsm" />
        <strong>{filePreview.kind === 'edit' ? 'Edit:' : 'Write:'}</strong>
        <samp title={filePreview.path}><bdi>{filePreview.path}</bdi></samp>
        {counts && (counts.added || counts.removed) ? <span className="transcript-file-counts" title={countTitles[counts.source]}>
          {counts.added ? <span data-count="added">+{counts.added}</span> : null}
          {counts.added && counts.removed ? ' ' : null}
          {counts.removed ? <span data-count="removed">-{counts.removed}</span> : null}
        </span> : null}
      </header>}
      {expanded && (kind === 'thought' ? <Reasoning text={text} full={fullActivity} />
        : preview ? <ToolPreview {...preview} live={live} animateInitially={manualExpansion === undefined} />
        : <ToolPreview kind="text" output={text} live={live} animateInitially={false} />)}
      {expanded && activity.fullOutput && <FullOutputAction sessionId={sessionId} output={activity.fullOutput} />}
      {commandFooter && duration && <footer className="transcript-command-clock" aria-label="Command execution time">
        execute · <Icon icon="clock" size="xsm" /><time className="transcript-activity-duration">{duration}</time>
      </footer>}
    </section>
  </VStack>;
}

export const MessageContent = memo(function MessageContent({role, text, sessionId, activity, autoExpandPreview = false, fullActivity = false, working = false, streaming}: {
  role: string; text: string; sessionId?: string; activity?: TranscriptActivity; autoExpandPreview?: boolean; fullActivity?: boolean; working?: boolean; streaming?: boolean;
}) {
  if (role === 'assistant') {
    // Footnotes and link definitions resolve references across the whole document.
    return streaming && !text.includes('[^') && !text.includes(']:')
      ? <StreamingMarkdown text={text} sessionId={sessionId} />
      : <AssistantMarkdown text={text} sessionId={sessionId} />;
  }
  if (role === 'irc' || role === 'jam') {
    const label = role === 'irc' ? 'IRC message' : jamNoticeLabel(text);
    return (
      <VStack as="section" aria-label={label} className="transcript-irc" data-notice={role} gap={1} padding={3}>
        <Collapsible key={autoExpandPreview ? 'latest' : 'history'} defaultIsOpen={autoExpandPreview} chevronPosition="start"
          trigger={<Text type="code" weight="semibold" color="secondary">{label}</Text>}>
          <Text as="p" type="code" style={plainStyle} data-transcript-message="">{text}</Text>
        </Collapsible>
      </VStack>
    );
  }
  if (activity) return <ActivityRow activity={activity} text={text} sessionId={sessionId}
    autoExpandPreview={autoExpandPreview} fullActivity={fullActivity} working={working} />;
  return <Text as="p" display="block" style={plainStyle} data-transcript-message="">{text}</Text>;
});
