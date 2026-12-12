import {useCallback, useId, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Heading, Text} from '@astryxdesign/core/Text';
import type {ActivityRow} from '../shared/sessionTimeline';
import {SessionActivityComparison} from './SessionActivityComparison';
import {formatDurationMs} from './sessionActivityModel';
import {
  activityWindow, buildActivityTree, initialVisibleActivityRows, moveActivityFocus, relocateActivityAnchor,
  type ActivityTree, type TimelineEntry,
} from './sessionActivityTree';
import {summarizeActivity, type ActivityMetric, type ActivityMetrics} from './sessionTimelineMetrics';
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
    className="activity-timeline-panel" height="100%" minHeight={0} isScrollable padding={3} gap={3}>
    <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
      <Heading level={2}>Session Activity</Heading>
      {(sessionId || comparing) && <Button ref={comparisonToggle} size="sm" variant="ghost"
        label={comparing ? 'Back to timeline' : 'Compare sessions'}
        aria-expanded={comparing} aria-controls={comparing ? comparisonId : undefined}
        onClick={() => setComparisonSessionId(comparing ? undefined : sessionId ?? undefined)} />}
    </HStack>
    {comparisonSessionId !== undefined ? <VStack id={comparisonId}>
      <SessionActivityComparison sessionId={comparisonSessionId} sessions={sessions} onOpenTimeline={id => {
        setComparisonSessionId(undefined);
        comparisonToggle.current?.focus();
        onOpenTimeline(id);
      }} />
    </VStack> : !sessionId ? <Text color="secondary">Select a local session to view its activity.</Text> : <>
      <VStack gap={1}>
        <Text weight="semibold">{session?.title || 'Selected session'}</Text>
        <Text color="secondary" type="supporting">
          Harness: {source ?? notRecorded}{live === undefined ? '' : live ? ' · Live journal' : ' · Local history'}
        </Text>
      </VStack>
      {error !== undefined ? <VStack gap={1} hAlign="start">
        <Text role="alert">Session activity unavailable: {error}</Text>
        <Button size="sm" variant="secondary" label="Retry" onClick={refresh} />
      </VStack> : !tree || !metrics ? <Spinner label="Loading session activity…" /> : !tree.entries.length ? (
        <Text color="secondary">No activity recorded for this session yet.</Text>
      ) : <>
        <LatestContext tree={tree} />
        <ActivityTimeline key={sessionId} tree={tree} turnMetrics={metrics.turns}
          sessionId={sessionId} onJumpToChat={onJumpToChat} onOpenDecisions={onOpenDecisions} />
        <VStack as="section" aria-label="Session metrics" gap={1}>
          <Heading level={3}>Session metrics</Heading>
          <Metrics readings={metrics.session} />
        </VStack>
      </>}
    </>}
  </VStack>;
}

function LatestContext({tree}: {tree: ActivityTree}) {
  const source = tree.context;
  const reading = source?.context;
  return <Text as="p" type="supporting" data-activity-context data-used={reading?.used} data-window={reading?.window}>
    Recorded context: {source
      ? `${number.format(source.context.used)} / ${number.format(source.context.window)} tokens`
        + ` (${percent.format(source.context.used / source.context.window)}${source.context.estimated ? ', estimated' : ''})`
        + ` · ${kinds[source.kind]} #${source.id}`
      : tree.hasContext ? 'incomplete (no matching used and window reading)' : 'not recorded'}
  </Text>;
}

interface Viewport {first: number; visible: number}

function ActivityTimeline({tree, turnMetrics, ...actions}: RowActions & {
  tree: ActivityTree;
  turnMetrics: ReadonlyMap<string, ActivityMetrics>;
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

  function select(entry: TimelineEntry, focus: boolean) {
    setFocusedId(entry.row.id);
    setSelectedId(entry.row.id);
    if (focus) viewport.current!.focus();
    bringIntoView(entry);
  }

  function onKeyDown(event: KeyboardEvent<HTMLElement>) {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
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
  return <VStack gap={2}>
    <VStack gap={1}>
      <Heading level={3}>Timeline</Heading>
      <Text id={`${id}-instructions`} type="supporting" color="secondary">
        {number.format(count)} records. Use arrows or Home and End to move; Enter or Space selects.
      </Text>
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
              className="activity-timeline-row" vAlign="center"
              style={{'--activity-index': index, '--activity-indent': Math.min(depth - 1, 4)} as CSSProperties}
              onClick={() => select(entry, true)}>
              <Text weight={row.kind === 'turn' ? 'semibold' : undefined} maxLines={1} hasTruncateTooltip={false}>
                {row.label || kinds[row.kind]}
              </Text>
              <Text type="supporting" color="secondary" maxLines={1} hasTruncateTooltip={false}>
                {kinds[row.kind]}{row.status && ` · ${row.status}`}
              </Text>
            </VStack>;
          })}
        </VStack>
      </VStack>
    </VStack>
    {selected ? <RowDetails key={selected.row.id} entry={selected} tree={tree}
      turnMetrics={turnMetrics.get(selected.row.id)} onSelectTurn={entry => select(entry, true)} {...actions} />
      : <Text color="secondary">Select an activity record to see its details.</Text>}
  </VStack>;
}

function RowDetails({entry, tree, turnMetrics, onSelectTurn, sessionId, onJumpToChat, onOpenDecisions}: RowActions & {
  entry: TimelineEntry;
  tree: ActivityTree;
  turnMetrics?: ActivityMetrics;
  onSelectTurn: (turn: TimelineEntry) => void;
}) {
  const {row, parent, turn} = entry;
  const {usage, context, chat} = row;
  return <VStack as="section" aria-label="Activity details" data-activity-details gap={2}>
    <Heading level={3}>
      {kinds[row.kind]} #{row.id}{row.label && `: ${row.label}`}
    </Heading>
    <VStack as="dl" className="activity-timeline-readings" gap={1}>
      <Reading label="Status" value={row.status || notRecorded} />
      {turn && <Reading label="Turn" value={`#${turn.row.id} ${turn.row.label}`} />}
      {parent && parent !== turn && <Reading label="Parent" value={`#${parent.row.id} ${parent.row.label}`} />}
      <Reading label="Started" value={row.started === undefined ? notRecorded : new Date(row.started).toLocaleString()} />
      <Reading label="Ended" value={row.ended === undefined ? notRecorded : new Date(row.ended).toLocaleString()} />
      <Reading label="Duration" value={formatDurationMs(row.durationMs) || notRecorded} />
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
    {row.detail && row.kind !== 'compaction' && <Text as="p">{row.detail}</Text>}
    {turnMetrics && <VStack gap={1}>
      <Heading level={4}>Turn metrics</Heading>
      <Metrics readings={turnMetrics} />
    </VStack>}
    {row.kind === 'compaction' && <>
      <CoveredTurns covers={row.covers} tree={tree} onSelect={onSelectTurn} />
      <Text color="secondary" type="supporting">{chat
        ? 'Open this compaction in Chat for any recorded summary.' : 'No Chat source was recorded for this compaction.'}</Text>
    </>}
    <HStack gap={1} wrap="wrap">
      {row.kind === 'decision' && row.status === 'waiting' ? (
        <Button size="sm" variant="secondary" label="Open pending decisions" onClick={onOpenDecisions} />
      ) : chat && (
        <Button size="sm" variant="secondary" label="Show in Chat" onClick={() => onJumpToChat(sessionId, chat)} />
      )}
    </HStack>
  </VStack>;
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
  return <HStack gap={1} wrap="wrap">
    <dt><Text type="supporting" color="secondary">{label}:</Text></dt>
    <dd><Text type="supporting">{value}</Text></dd>
  </HStack>;
}

function formatMetric(metric: ActivityMetric, format: (value: number) => string): string {
  if (metric.coverage === 'unreported') return notRecorded;
  const value = format(metric.value);
  return metric.coverage === 'partial' ? `${value} (partial)` : value;
}

function Metrics({readings}: {readings: ActivityMetrics}) {
  return <VStack as="dl" className="activity-timeline-readings" gap={1}>
    <Reading label="Elapsed wall time" value={formatMetric(readings.wallMs, formatDurationMs)} />
    <Reading label="Summed step time" value={formatMetric(readings.stepMs, formatDurationMs)} />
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
