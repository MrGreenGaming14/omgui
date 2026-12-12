import {useEffect, useMemo, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector, type SelectorOptionData} from '@astryxdesign/core/Selector';
import {Heading, Text} from '@astryxdesign/core/Text';
import {formatDurationMs} from './sessionActivityModel';
import {
  compareActivityMetric,
  resolveComparisonSessions,
  summarizeActivity,
  type ActivityComparisonSelection,
  type ActivityComparisonSession,
  type ActivityMetrics,
  type ActivitySummary,
} from './sessionTimelineMetrics';
import {useSessionTimeline} from './useSessionTimeline';

interface SessionActivityComparisonProps {
  sessionId: string;
  sessions: readonly ActivityComparisonSession[];
  onOpenTimeline: (id: string) => void;
}

const slots = [0, 1, 2] as const;
const noSelection = '.none';
const numberFormat = new Intl.NumberFormat();
const percentFormat = new Intl.NumberFormat(undefined, {style: 'percent', maximumFractionDigits: 1, signDisplay: 'exceptZero'});
const harnessNames: Partial<Record<string, string>> = {
  'claude-code': 'Claude Code', codex: 'Codex', opencode: 'OpenCode', acp: 'ACP', antigravity: 'Antigravity',
};
const comparisonMetrics: readonly [keyof ActivityMetrics, string][] = [
  ['wallMs', 'Wall time'], ['stepMs', 'Summed step time'], ['turns', 'Turns'], ['calls', 'Calls'],
  ['failures', 'Call failures'], ['tokens', 'Parent tokens'], ['inputTokens', 'Parent input tokens'],
  ['outputTokens', 'Parent output tokens'], ['cacheReadTokens', 'Cache read tokens'], ['cacheWriteTokens', 'Cache write tokens'],
  ['compactions', 'Compactions'],
];

function useComparisonTimeline(session: ActivityComparisonSession | undefined, enabled: boolean) {
  const id = session?.id;
  const [blocked, setBlocked] = useState<{id: string; error: string}>();
  const blockedError = blocked?.id === id ? blocked?.error : undefined;
  const {rows, harness, error} = useSessionTimeline(id ?? null, enabled && id !== undefined && blockedError === undefined);
  useEffect(() => {
    if (id !== undefined && error) setBlocked({id, error});
    else if (blocked && blocked.id !== id) setBlocked(undefined);
  }, [id, error, blocked]);
  const sourceHarness = harness ?? session?.harness ?? '';
  const summary = useMemo(() => rows && summarizeActivity(rows, sourceHarness), [rows, sourceHarness]);
  return {summary, error: error ?? blockedError, retry: () => setBlocked(undefined)};
}

function ComparisonMetrics({summary, baseline}: {summary: ActivitySummary; baseline?: ActivitySummary}) {
  return <VStack as="dl" gap={1} style={{margin: 0}}>
    {comparisonMetrics.map(([key, label]) => {
      const metric = summary.session[key];
      const comparison = baseline && compareActivityMetric(key, summary, baseline);
      const value = metric.value === undefined ? 'Not reported' : key === 'wallMs' || key === 'stepMs'
        ? formatDurationMs(metric.value) : numberFormat.format(metric.value);
      const delta = comparison?.kind === 'delta' ? percentFormat.format(comparison.percent / 100)
        : comparison?.kind === 'accounting' ? 'Not comparable'
          : comparison?.kind === 'zero-baseline' ? 'Zero baseline'
            : comparison?.kind === 'coverage' && metric.coverage === 'observed' ? 'Incomplete baseline' : undefined;
      return <HStack key={key} className="activity-detail-row">
        <dt><Text type="supporting">{label}</Text></dt>
        <dd className="activity-detail-value" style={{margin: 0}}><Text type="supporting">
          {value}{metric.coverage === 'partial' ? ' (partial)' : ''}{delta ? ` · ${delta}` : ''}
        </Text></dd>
      </HStack>;
    })}
  </VStack>;
}

/** Mounted by the Activity tile only while shown and in comparison mode. */
export function SessionActivityComparison({sessionId, sessions, onOpenTimeline}: SessionActivityComparisonProps) {
  const [selection, setSelection] = useState<ActivityComparisonSelection>(() => [sessionId, null, null]);
  const [baselineId, setBaselineId] = useState<string | null>(null);
  const resolved = resolveComparisonSessions(selection, sessions);
  const comparing = selection.filter(id => id !== null).length >= 2;
  const first = useComparisonTimeline(resolved[0], comparing);
  const second = useComparisonTimeline(resolved[1], comparing);
  const third = useComparisonTimeline(resolved[2], comparing);
  const timelines = [first, second, third] as const;
  const baselineIndex = baselineId === null ? -1 : selection.indexOf(baselineId);
  const baseline = timelines[baselineIndex]?.summary;
  const baselineUnavailable = baselineIndex >= 0 && (!resolved[baselineIndex] || timelines[baselineIndex].error);
  const baselineOptions = slots.flatMap<SelectorOptionData>(slot => {
    const id = selection[slot];
    if (id === null) return [];
    const session = resolved[slot];
    if (!session || timelines[slot].error) {
      return id === baselineId ? [{value: id, label: `Session ${slot + 1}: Unavailable`, disabled: true}] : [];
    }
    return [{value: id, label: `Session ${slot + 1}: ${session.title}`}];
  });

  function chooseSession(slot: (typeof slots)[number], value: string | null | undefined) {
    const id = !value || value === noSelection ? null : value;
    if (id !== null && (!sessions.some(session => session.id === id) || selection.some((other, i) => i !== slot && other === id))) return;
    const next: [string | null, string | null, string | null] = [...selection];
    next[slot] = id;
    setSelection(next);
    if (baselineId === selection[slot] && baselineId !== id) setBaselineId(null);
  }

  return <VStack gap={3} aria-label="Session comparison">
    <HStack gap={2} vAlign="start" wrap="wrap">
      {slots.map(slot => {
        const id = selection[slot];
        const options = sessions.filter(session => !selection.includes(session.id) || session.id === id)
          .map(session => ({value: session.id, label: session.title, description: harnessNames[session.harness] ?? session.harness}));
        return <VStack key={slot} style={{flex: '1 1 12rem', minWidth: 0}}>
          <Selector label={`Session ${slot + 1}`} value={id ?? noSelection} size="sm" width="100%"
            hasSearch={options.length > 8} onChange={value => chooseSession(slot, value)} options={[
              {value: noSelection, label: slot === 2 ? 'No third session' : 'Choose a session'},
              ...(id !== null && !resolved[slot] ? [{value: id, label: 'Unavailable session', disabled: true}] : []),
              ...options,
            ]} />
        </VStack>;
      })}
      <VStack style={{flex: '1 1 12rem', minWidth: 0}}>
        <Selector label="Baseline" value={baselineId ?? noSelection} size="sm" width="100%" isDisabled={!comparing}
          options={[{value: noSelection, label: 'Choose a baseline'}, ...baselineOptions]}
          onChange={value => setBaselineId(value && value !== noSelection ? value : null)} />
      </VStack>
    </HStack>
    {!comparing ? <Text as="p" role="status">Choose two or three local sessions to compare.</Text> : <>
      {baselineUnavailable ? <Text as="p" role="status">The selected baseline is unavailable. Choose another baseline to see percentage differences.</Text>
        : baselineId === null ? <Text as="p" role="status">Choose a baseline to see percentage differences.</Text> : null}
      <Text as="p" type="supporting" color="secondary">Counts reflect recorded activity. Percentage differences require comparable, fully observed metrics and a nonzero baseline.</Text>
    </>}
    <HStack gap={2} vAlign="start" wrap="wrap">
      {slots.map(slot => {
        const id = selection[slot];
        const session = resolved[slot];
        const {summary, error, retry} = timelines[slot];
        const sourceHarness = summary?.harness || session?.harness;
        if (id === null || (!comparing && session)) return null;
        return <VStack as="section" key={slot} gap={2} data-activity-comparison-session
          style={{flex: '1 1 16rem', minWidth: 0}}>
          <Heading level={3} className="activity-title">{session?.title ?? `Session ${slot + 1}`}</Heading>
          {!session || error ? <Text as="p" role="status">This session is no longer available.</Text> : <>
            <Text type="supporting" color="secondary">{sourceHarness ? harnessNames[sourceHarness] ?? sourceHarness : 'Harness not reported'}{id === baselineId ? ' · Baseline' : ''}</Text>
            <Button label="Open timeline" aria-label={`Open timeline for ${session.title}`} size="sm" variant="secondary"
              onClick={() => onOpenTimeline(id)} />
            {summary ? <ComparisonMetrics summary={summary} baseline={id === baselineId ? undefined : baseline} />
              : <Text as="p" role="status">Loading session activity…</Text>}
          </>}
          {session && error && <Button label="Retry" size="sm" variant="secondary" onClick={retry} />}
        </VStack>;
      })}
    </HStack>
  </VStack>;
}
