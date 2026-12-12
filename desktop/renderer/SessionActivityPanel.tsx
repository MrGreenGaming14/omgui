import {useCallback, useId, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent, type ReactNode} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Heading, Text} from '@astryxdesign/core/Text';
import type {ActivityRow} from '../shared/sessionTimeline';
import {SessionActivityComparison} from './SessionActivityComparison';
import {formatTimelineDuration as duration} from './sessionActivityModel';
import {
  activityWindow, buildActivityTree, initialVisibleActivityRows, moveActivityFocus, relocateActivityAnchor,
  type ActivityTree, type TimelineEntry,
} from './sessionActivityTree';
import {summarizeActivity, type ActivityMetric, type ActivityMetrics, type ActivitySummary} from './sessionTimelineMetrics';
import {useSessionTimeline} from './useSessionTimeline';

interface SessionActivityPanelProps {
  sessionId: string | null;
  shown: boolean;
  sessions: readonly {id: string; title: string; harness: string}[];
  onOpenTimeline: (id: string) => void;
  onJumpToChat: (sessionId: string, anchor: string) => void;
  onOpenDecisions: () => void;
}

type RowActions = Pick<SessionActivityPanelProps, 'onJumpToChat' | 'onOpenDecisions'> & {sessionId: string};
const notRecorded = 'Not recorded';
const number = new Intl.NumberFormat();
const percent = new Intl.NumberFormat(undefined, {style: 'percent', maximumFractionDigits: 1});
const kinds: Record<ActivityRow['kind'], string> = {
  turn: 'Turn', model: 'Model', call: 'Tool call', job: 'Job', decision: 'Decision', error: 'Error', compaction: 'Compaction',
};
const paths = {
  turn: 'M3 5h18M3 12h12M3 19h8',
  call: 'm4 6 6 6-6 6m9-1h7',
  model: 'm11 3 2.5 6.5L20 12l-6.5 2.5L11 21l-2.5-6.5L2 12l6.5-2.5ZM19 2v5m-2.5-2.5h5',
  job: 'M8 4h8v5H8zM3 16h7v5H3zM14 16h7v5h-7zM12 9v4M6.5 16v-3h11v3',
  decision: 'M12 2 3 6v5q0 7 9 11 9-4 9-11V6ZM8 12l3 3 5-6',
  compaction: 'M3 4h18M3 20h18M3 12h18M9 7l3 3 3-3m-6 10 3-3 3 3',
  error: 'M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20ZM9 9l6 6m0-6-6 6',
  done: 'M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20ZM7.5 12l3 3 6-6',
  running: 'M21 12a9 9 0 1 1-9-9m0 6a3 3 0 1 0 0 6 3 3 0 0 0 0-6',
  waiting: 'M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20ZM10 9v6m4-6v6',
  cancelled: 'M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20ZM5 19 19 5',
  unknown: 'M4 12h16',
  clock: 'M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20ZM12 6v6l4 2',
  tokens: 'm2 7 10-5 10 5-10 5ZM2 12l10 5 10-5M2 17l10 5 10-5',
  context: 'M3 18a10 10 0 1 1 18 0M12 14l5-6M5 18h14',
  compare: 'M3 7h17l-4-4m5 14H4l4 4',
  back: 'M20 12H4m7-7-7 7 7 7',
  close: 'm6 6 12 12M6 18 18 6',
  metrics: 'M4 20V9m8 11V4m8 16v-7',
  chat: 'M4 3h16v14H9l-5 4ZM8 8h8m-8 4h5',
};
function Glyph({name}: {name: keyof typeof paths}) {
  return <svg aria-hidden="true" className="activity-glyph" viewBox="0 0 24 24" fill="none" stroke="currentColor"
    strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round"><path d={paths[name]} /></svg>;
}

function stateIcon(status?: string) {
  switch (status) {
    case 'answered': case 'done': return 'done';
    case 'error': return 'error';
    case 'running': case 'streaming': return 'running';
    case 'pending': case 'waiting': return 'waiting';
    case 'cancelled': return 'cancelled';
    default: return 'unknown';
  }
}

function stateLabel(row: ActivityRow) {
  if (row.status === 'error') return 'Failed';
  if (row.kind === 'decision' && row.status === 'waiting') return 'Needs you';
  return row.status ? row.status[0].toUpperCase() + row.status.slice(1) : notRecorded;
}

function recordName(entry: TimelineEntry) {
  const {row} = entry;
  if (row.kind === 'turn') return `Turn ${entry.turnNumber}`;
  if (row.kind === 'job') return `${row.label} #${row.id}`;
  if (row.kind === 'decision' && entry.parent?.row.kind === 'call') return `${row.label} · ${entry.parent.row.label}`;
  return row.label || kinds[row.kind];
}

export function SessionActivityPanel({shown, ...props}: SessionActivityPanelProps) {
  // Close both the timeline feed and any comparison reads when the tile is hidden.
  return shown ? <SessionActivityContent {...props} /> : null;
}

function SessionActivityContent({sessionId, sessions, onOpenTimeline, onJumpToChat, onOpenDecisions}:
  Omit<SessionActivityPanelProps, 'shown'>) {
  const [comparisonSessionId, setComparisonSessionId] = useState<string>();
  const comparing = comparisonSessionId !== undefined;
  const {rows, live, harness, error, refresh} = useSessionTimeline(sessionId, !comparing);
  const tree = useMemo(() => rows && buildActivityTree(rows), [rows]);
  const session = sessions.find(entry => entry.id === sessionId);
  const source = harness || session?.harness;
  const metrics = useMemo(() => rows && summarizeActivity(rows, source ?? ''), [rows, source]);
  const comparisonToggle = useRef<HTMLButtonElement>(null);
  const comparisonId = useId();

  return <VStack as="section" aria-label="Session Activity" data-session-activity
    className="activity-timeline-panel" width="100%" height="100%" minHeight={0}>
    <HStack className="activity-heading" gap={2} vAlign="center" hAlign="between" paddingInline={4} paddingBlock={3}>
      <VStack gap={1} className="activity-identity">
        <Heading level={2} maxLines={1}>{comparing ? 'Compare sessions' : session?.title || 'Session Activity'}</Heading>
        {!comparing && sessionId && <HStack gap={2} vAlign="center">
          {live !== undefined && <Text color="secondary" className="activity-source" data-live={live}>
            {live ? 'Live journal' : 'Local history'}
          </Text>}
          {source && <Text color="secondary" maxLines={1}>{source}</Text>}
        </HStack>}
      </VStack>
      {(sessionId || comparing) && <Button ref={comparisonToggle} size="sm" variant="secondary"
        icon={<Glyph name={comparing ? 'back' : 'compare'} />}
        aria-label={comparing ? 'Back to timeline' : 'Compare sessions'}
        aria-expanded={comparing} aria-controls={comparing ? comparisonId : undefined}
        onClick={() => setComparisonSessionId(comparing ? undefined : sessionId ?? undefined)}
        label={comparing ? 'Back to timeline' : 'Compare sessions'}>
        {comparing ? 'Timeline' : 'Compare'}
      </Button>}
    </HStack>
    {comparisonSessionId !== undefined ? <VStack id={comparisonId} isScrollable className="activity-scroll" padding={4}>
      <SessionActivityComparison sessionId={comparisonSessionId} sessions={sessions} onOpenTimeline={id => {
        setComparisonSessionId(undefined);
        comparisonToggle.current?.focus();
        onOpenTimeline(id);
      }} />
    </VStack> : !sessionId ? <Text color="secondary">Select a local session to view its activity.</Text> :
      error !== undefined ? <VStack gap={1} hAlign="start" padding={4} isScrollable>
        <Text role="alert">Session activity unavailable: {error}</Text>
        <Button size="sm" variant="secondary" label="Retry" onClick={refresh} />
      </VStack> : !tree || !metrics ? <Spinner label="Loading session activity…" /> : !tree.entries.length ? (
        <Text color="secondary">No activity recorded for this session yet.</Text>
      ) : <ActivityTimeline key={sessionId} tree={tree} metrics={metrics}
        sessionId={sessionId} onJumpToChat={onJumpToChat} onOpenDecisions={onOpenDecisions} />}
  </VStack>;
}

function Stat({icon, label, value, partial, children}: {
  icon: keyof typeof paths; label: string; value?: string; partial?: boolean; children: ReactNode;
}) {
  return <VStack gap={1} className="activity-stat" data-stat={icon}>
    <HStack vAlign="center" gap={1.5}><Glyph name={icon} /><Text color="secondary" weight="medium">{label}</Text></HStack>
    <HStack vAlign="center" gap={2} wrap="wrap">
      <Text className="activity-figure" weight="semibold" hasTabularNumbers>{value ?? '—'}</Text>
      {partial && <Text type="supporting" color="secondary">Partial</Text>}
    </HStack>
    <Text color="secondary" className="activity-stat-note">{children}</Text>
  </VStack>;
}

function Overview({tree, readings}: {tree: ActivityTree; readings: ActivityMetrics}) {
  const {wallMs, stepMs, tokens, inputTokens, outputTokens, failures, calls} = readings;
  const source = tree.context;
  const context = source?.context;
  return <HStack className="activity-overview" aria-label="Session overview">
    <Stat icon="clock" label="Wall time" value={wallMs.value === undefined ? undefined : duration(wallMs.value)}
      partial={wallMs.coverage === 'partial'}>
      {stepMs.value === undefined ? 'No timed steps' : `${formatMetric(stepMs, duration)} in steps`}
    </Stat>
    <Stat icon="tokens" label="Model tokens" value={tokens.value === undefined ? undefined : formatCount(tokens.value)}
      partial={tokens.coverage === 'partial'}>
      {`${inputTokens.value === undefined ? '—' : formatCount(inputTokens.value)} in · ${outputTokens.value === undefined ? '—' : formatCount(outputTokens.value)} out`}
    </Stat>
    <VStack data-activity-context data-used={context?.used} data-window={context?.window}>
      <Stat icon="context" label={source ? `${kinds[source.kind]} #${source.id} context` : 'Context'}
        value={context && `${context.estimated ? '≈ ' : ''}${percent.format(context.used / context.window)}`}>
        {context ? `${formatCount(context.used)} / ${formatCount(context.window)} tokens${context.estimated ? ' · estimated' : ''}`
          : tree.hasContext ? 'Incomplete reading' : notRecorded}
      </Stat>
    </VStack>
    <Stat icon="error" label="Failed calls" value={failures.value === undefined ? undefined : formatCount(failures.value)}
      partial={failures.coverage === 'partial'}>
      {calls.value === undefined ? notRecorded : `${formatCount(calls.value)} tool call${calls.value === 1 ? '' : 's'}`}
    </Stat>
  </HStack>;
}

function Track({row, range}: {row: ActivityRow; range: NonNullable<ActivityTree['range']>}) {
  const {started, ended} = row;
  return <HStack className="activity-track" aria-hidden="true" vAlign="center">
    {started !== undefined && (ended === undefined || ended >= started) &&
      <HStack className="activity-mark" data-mark={ended === undefined ? 'start' : ended === started ? 'instant' : 'interval'}
        style={{insetInlineStart: `${100 * (started - range.start) / range.span}%`,
          inlineSize: `${100 * ((ended ?? started) - started) / range.span}%`}} />}
  </HStack>;
}

interface Viewport {first: number; visible: number}

function ActivityTimeline({tree, metrics, ...actions}: RowActions & {
  tree: ActivityTree;
  metrics: ActivitySummary;
}) {
  const {entries, byId} = tree;
  const count = entries.length;
  const id = useId();
  const viewport = useRef<HTMLElement>(null);
  const canvas = useRef<HTMLElement>(null);
  const previousTree = useRef<ActivityTree>(undefined);
  const scrollAnchor = useRef(0);
  const [window, setWindow] = useState<Viewport>({first: 0, visible: initialVisibleActivityRows});
  const [focusedId, setFocusedId] = useState<string>();
  const [selectedId, setSelectedId] = useState<string>();
  const [showMetrics, setShowMetrics] = useState(false);
  const selected = selectedId === undefined ? undefined : byId.get(selectedId);
  const candidate = focusedId === undefined ? selected : byId.get(focusedId);
  const firstVisible = Math.min(window.first, count - 1);
  const {start, end} = activityWindow(count, firstVisible, window.visible);
  const lastVisible = Math.min(firstVisible + window.visible, end);
  const focused = candidate && candidate.index >= firstVisible && candidate.index < lastVisible
    ? candidate : entries[firstVisible];

  const syncScroll = useCallback(() => {
    const element = viewport.current!;
    const rowSize = canvas.current!.offsetHeight / previousTree.current!.entries.length;
    if (!rowSize) return;
    const position = element.scrollTop / rowSize;
    const first = Math.floor(position);
    const visible = Math.max(1, Math.ceil(position - first + element.clientHeight / rowSize));
    scrollAnchor.current = position;
    setWindow(previous => previous.first === first && previous.visible === visible ? previous : {first, visible});
  }, []);

  useLayoutEffect(() => {
    const element = viewport.current!;
    const rowSize = canvas.current!.offsetHeight / count;
    const previous = previousTree.current;
    previousTree.current = tree;
    if (previous && previous !== tree) {
      const position = scrollAnchor.current;
      const first = Math.floor(position);
      const next = relocateActivityAnchor(previous, tree, first);
      if (next !== first) element.scrollTop = (next + position - first) * rowSize;
    }
    syncScroll();
  }, [tree, count, syncScroll]);

  useLayoutEffect(() => {
    const element = viewport.current!;
    const observer = new element.ownerDocument.defaultView!.ResizeObserver(syncScroll);
    observer.observe(element);
    observer.observe(canvas.current!);
    return () => observer.disconnect();
  }, [syncScroll]);

  function bringIntoView(entry: TimelineEntry) {
    const element = viewport.current!;
    const rowSize = canvas.current!.offsetHeight / count;
    const top = entry.index * rowSize;
    const bottom = top + rowSize;
    if (top < element.scrollTop) element.scrollTop = top;
    else if (bottom > element.scrollTop + element.clientHeight) element.scrollTop = bottom - element.clientHeight;
    syncScroll();
  }

  // The inspector can change the viewport height after a keyboard selection.
  useLayoutEffect(() => {
    if (selected) bringIntoView(selected);
  }, [selectedId]);

  function select(entry: TimelineEntry, focus: boolean) {
    setFocusedId(entry.row.id);
    setShowMetrics(false);
    setSelectedId(entry.row.id);
    if (focus) viewport.current!.focus();
    bringIntoView(entry);
  }

  function closeInspector() {
    setShowMetrics(false);
    setSelectedId(undefined);
    viewport.current!.focus();
  }

  function jumpTo(matches: (row: ActivityRow) => boolean) {
    const next = entries.find(entry => entry.index > (selected?.index ?? -1) && matches(entry.row))
      ?? entries.find(entry => matches(entry.row));
    if (next) select(next, true);
  }

  function onKeyDown(event: KeyboardEvent<HTMLElement>) {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    if (event.key === 'Escape' && (selected || showMetrics)) {
      event.stopPropagation();
      closeInspector();
      return;
    }
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      event.stopPropagation();
      select(focused, false);
      return;
    }
    const next = moveActivityFocus(tree, focused, event.key);
    if (!next) return;
    event.preventDefault();
    event.stopPropagation();
    setFocusedId(next.row.id);
    bringIntoView(next);
  }

  const rowId = (entry: TimelineEntry) => `${id}-row-${entry.row.id}`;
  const {range} = tree;
  return <VStack className="activity-view" minHeight={0} data-timed={Boolean(range)}>
    <Overview tree={tree} readings={metrics.session} />
    <HStack className="activity-toolbar" vAlign="center" gap={2} paddingInline={4} wrap="wrap">
      <Heading level={3}>Timeline</Heading>
      <Text color="secondary" id={`${id}-instructions`}>{number.format(count)} records
        <Text className="activity-assist">. Arrows or Home and End move; Enter or Space selects. Escape closes details.
          Bars show recorded intervals, rings mark starts, dots mark zero duration. A dash means not recorded.</Text>
      </Text>
      <HStack className="activity-tools" gap={1} vAlign="center" wrap="wrap">
        {tree.running > 0 && <Button size="sm" variant="ghost" icon={<Glyph name="running" />} data-tone="running"
          label={`${tree.running} running`} tooltip="Jump to next running step"
          onClick={() => jumpTo(row => row.kind !== 'turn' && stateIcon(row.status) === 'running')} />}
        {tree.failed > 0 && <Button size="sm" variant="ghost" icon={<Glyph name="error" />} data-tone="error"
          label={`${tree.failed} failed`} tooltip="Jump to next failure" onClick={() => jumpTo(row => row.status === 'error')} />}
        {tree.pending > 0 && <Button size="sm" variant="ghost" icon={<Glyph name="decision" />} data-tone="waiting"
          label={`${tree.pending} pending`} tooltip="Jump to next pending decision"
          onClick={() => jumpTo(row => row.kind === 'decision' && row.status === 'waiting')} />}
        <Button size="sm" variant="ghost" icon={<Glyph name="metrics" />} label="Session metrics" isIconOnly
          tooltip="Session metrics" aria-expanded={showMetrics} onClick={() => {
            setSelectedId(undefined);
            setShowMetrics(!showMetrics);
          }} />
      </HStack>
    </HStack>
    <HStack className="activity-columns activity-grid" aria-hidden="true" vAlign="center">
      <Text>Activity</Text><Text className="activity-state-heading">Status</Text>
      {range && <HStack className="activity-axis" hAlign="between">
        <Text>0s</Text><Text>{duration(range.span / 2)}</Text><Text>{duration(range.span)}</Text>
      </HStack>}
      <Text justify="end">Duration</Text>
    </HStack>
    <VStack ref={viewport} role="tree" aria-label="Session activity timeline" tabIndex={0}
        aria-describedby={`${id}-instructions`} aria-activedescendant={rowId(focused)}
        data-activity-timeline className="activity-timeline-tree" isScrollable
        style={{'--activity-count': count} as CSSProperties} onKeyDown={onKeyDown}
        onScroll={syncScroll}>
        <VStack ref={canvas} className="activity-timeline-canvas" role="presentation">
          {entries.slice(start, end).map(entry => {
            const {row, index, depth, position, siblingCount} = entry;
            return <VStack key={row.id} id={rowId(entry)} role="treeitem" aria-level={depth}
              aria-posinset={position} aria-setsize={siblingCount} aria-selected={row.id === selectedId}
              aria-expanded={entry.children?.length ? true : undefined} data-activity-row={row.id}
              data-kind={row.kind} data-activity-focused={row.id === focused.row.id || undefined}
              className="activity-timeline-row activity-grid" data-tone={stateIcon(row.status)}
              style={{'--activity-index': index, '--activity-indent': Math.min(depth - 1, 4)} as CSSProperties}
              onClick={() => select(entry, true)}>
              <HStack className="activity-name" vAlign="center" gap={2}>
                <Glyph name={row.kind} />
                <Text weight={row.kind === 'turn' ? 'bold' : 'medium'} maxLines={1} hasTruncateTooltip={false}>
                  {recordName(entry)}
                </Text>
                {row.kind === 'model' && row.usage?.total !== undefined &&
                  <Text className="activity-model-tokens" color="secondary">{formatCount(row.usage.total)} tokens</Text>}
              </HStack>
              <HStack className="activity-state" gap={1.5} vAlign="center">
                <Glyph name={stateIcon(row.status)} /><Text color="inherit" weight="medium" maxLines={1}
                  hasTruncateTooltip={false}>{stateLabel(row)}</Text>
              </HStack>
              {range && <Track row={row} range={range} />}
              <Text className="activity-duration" justify="end" hasTabularNumbers maxLines={1} hasTruncateTooltip={false}>
                {row.durationMs === undefined ? '—' : duration(row.durationMs)}
              </Text>
            </VStack>;
          })}
        </VStack>
      </VStack>
    {showMetrics ? <VStack className="activity-inspector" isScrollable padding={4} gap={3}>
      <HStack hAlign="between" vAlign="center">
        <Heading level={3}>Session metrics</Heading>
        <Button size="sm" variant="ghost" label="Close metrics" icon={<Glyph name="close" />} isIconOnly onClick={closeInspector} />
      </HStack>
      <Metrics readings={metrics.session} />
    </VStack> : selected && <RowDetails key={selected.row.id} entry={selected} tree={tree}
      turnMetrics={metrics.turns.get(selected.row.id)} onClose={closeInspector}
      onSelectTurn={entry => select(entry, true)} {...actions} />}
  </VStack>;
}

function RowDetails({entry, tree, turnMetrics, onSelectTurn, onClose, sessionId, onJumpToChat, onOpenDecisions}: RowActions & {
  entry: TimelineEntry;
  tree: ActivityTree;
  turnMetrics?: ActivityMetrics;
  onSelectTurn: (turn: TimelineEntry) => void;
  onClose: () => void;
}) {
  const {row, parent, turn} = entry;
  const {usage, context, chat} = row;
  return <VStack as="section" aria-label="Activity details" data-activity-details className="activity-inspector"
    isScrollable paddingInline={4} paddingBlock={3} gap={3}>
    <HStack vAlign="center" gap={2} wrap="wrap">
      <Heading level={3}>{recordName(entry)}</Heading>
      <Text color="secondary">{kinds[row.kind]} #{row.id} · {stateLabel(row)}</Text>
      <HStack className="activity-tools" gap={1} vAlign="center" wrap="wrap">
        {row.kind === 'decision' && row.status === 'waiting' ? (
          <Button size="sm" label="Open pending decisions" icon={<Glyph name="decision" />} onClick={onOpenDecisions} />
        ) : chat && (
          <Button size="sm" label="Show in Chat" icon={<Glyph name="chat" />} onClick={() => onJumpToChat(sessionId, chat)} />
        )}
        <Button size="sm" variant="ghost" label="Close details" icon={<Glyph name="close" />} isIconOnly onClick={onClose} />
      </HStack>
    </HStack>
    <VStack as="dl" className="activity-timeline-readings">
      {turn && <Reading label="Turn" value={`${turn.turnNumber} · #${turn.row.id}`} />}
      {parent && parent !== turn && <Reading label="Parent" value={`#${parent.row.id} ${parent.row.label}`} />}
      <Reading label="Started" value={timestamp(row.started)} />
      <Reading label="Ended" value={timestamp(row.ended)} />
      <Reading label="Duration" value={row.durationMs === undefined ? notRecorded : duration(row.durationMs)} />
      {context && <>
        <Reading label="Context used" value={formatCount(context.used)} />
        <Reading label="Context window" value={formatCount(context.window)} />
        {context.estimated && <Reading label="Context source" value="Estimated" />}
      </>}
      {usage && <>
        <Reading label="Usage" value={usage.mode === 'step' ? 'Step observation' : 'Cumulative aggregate'} />
        <Reading label="Total tokens" value={formatCount(usage.total)} />
        <Reading label="Input tokens" value={formatCount(usage.input)} />
        <Reading label="Output tokens" value={formatCount(usage.output)} />
        <Reading label="Cache read tokens" value={formatCount(usage.cacheRead)} />
        <Reading label="Cache write tokens" value={formatCount(usage.cacheWrite)} />
      </>}
    </VStack>
    {row.detail && <Text as="p">{row.detail}</Text>}
    {turnMetrics && <VStack gap={1}>
      <Heading level={4}>Turn metrics</Heading>
      <Metrics readings={turnMetrics} />
    </VStack>}
    {row.kind === 'compaction' && <>
      <CoveredTurns covers={row.covers} tree={tree} onSelect={onSelectTurn} />
      <Text color="secondary" type="supporting">{chat
        ? 'Open this compaction in Chat for any recorded summary.' : 'No Chat source was recorded for this compaction.'}</Text>
    </>}
  </VStack>;
}

function timestamp(value?: number) {
  return value === undefined ? notRecorded : new Date(value).toLocaleString(undefined, {
    month: 'short', day: 'numeric', year: 'numeric', hour: '2-digit', minute: '2-digit', second: '2-digit',
    fractionalSecondDigits: 3, hourCycle: 'h23',
  });
}

const coversPageSize = 20;

function CoveredTurns({covers, tree, onSelect}: {
  covers?: readonly string[];
  tree: ActivityTree;
  onSelect: (turn: TimelineEntry) => void;
}) {
  const [page, setPage] = useState(0);
  if (covers === undefined) return <Text>Covered turns: unknown (no coverage was recorded).</Text>;
  if (!covers.length) return <Text>Covered turns: none (explicitly recorded).</Text>;
  const start = Math.min(page * coversPageSize, Math.floor((covers.length - 1) / coversPageSize) * coversPageSize);
  const end = Math.min(start + coversPageSize, covers.length);
  return <VStack gap={1}>
    <Text weight="semibold">Recorded covered turns</Text>
    <HStack gap={1} wrap="wrap" vAlign="center">
      {covers.slice(start, end).map((id, index) => {
        const entry = tree.byId.get(id);
        return entry?.row.kind === 'turn' ? <Button key={`${id}-${start + index}`} size="sm" variant="ghost"
          label={`Turn #${id}`} data-activity-covered-turn={id} onClick={() => onSelect(entry)} />
          : <Text key={`${id}-${start + index}`} type="supporting" color="secondary">Turn #{id} (unavailable)</Text>;
      })}
    </HStack>
    {covers.length > coversPageSize && <HStack gap={1} wrap="wrap" vAlign="center">
      <Button label="Previous covered turns" size="sm" variant="ghost" isDisabled={!start}
        onClick={() => setPage(start / coversPageSize - 1)} />
      <Text type="supporting">{start + 1}–{end} of {covers.length}</Text>
      <Button label="Next covered turns" size="sm" variant="ghost" isDisabled={end === covers.length}
        onClick={() => setPage(start / coversPageSize + 1)} />
    </HStack>}
  </VStack>;
}

function formatCount(value?: number): string {
  return value === undefined ? notRecorded : number.format(value);
}

function Reading({label, value}: {label: string; value: string}) {
  return <VStack gap={0.5}>
    <dt><Text color="secondary">{label}</Text></dt>
    <dd><Text weight="medium" hasTabularNumbers>{value}</Text></dd>
  </VStack>;
}

function formatMetric(metric: ActivityMetric, format: (value: number) => string): string {
  if (metric.coverage === 'unreported') return notRecorded;
  const value = format(metric.value);
  return metric.coverage === 'partial' ? `${value} (partial)` : value;
}

function Metrics({readings}: {readings: ActivityMetrics}) {
  return <VStack as="dl" className="activity-timeline-readings">
    <Reading label="Elapsed wall time" value={formatMetric(readings.wallMs, duration)} />
    <Reading label="Summed step time" value={formatMetric(readings.stepMs, duration)} />
    <Reading label="Turns" value={formatMetric(readings.turns, formatCount)} />
    <Reading label="Tool calls" value={formatMetric(readings.calls, formatCount)} />
    <Reading label="Tool call failures" value={formatMetric(readings.failures, formatCount)} />
    <Reading label="Compactions" value={formatMetric(readings.compactions, formatCount)} />
    <Reading label="Parent model tokens" value={formatMetric(readings.tokens, formatCount)} />
    <Reading label="Input tokens" value={formatMetric(readings.inputTokens, formatCount)} />
    <Reading label="Output tokens" value={formatMetric(readings.outputTokens, formatCount)} />
    <Reading label="Cache read tokens" value={formatMetric(readings.cacheReadTokens, formatCount)} />
    <Reading label="Cache write tokens" value={formatMetric(readings.cacheWriteTokens, formatCount)} />
  </VStack>;
}
