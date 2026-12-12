import {useEffect, useMemo, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector, type SelectorOptionData} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {formatTimelineDuration} from './sessionActivityModel';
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
  ['wallMs', 'Wall time'], ['stepMs', 'Summed step time'], ['turns', 'Turns'], ['calls', 'Tool calls'],
  ['failures', 'Failed calls'], ['compactions', 'Compactions'], ['tokens', 'Parent tokens'],
  ['inputTokens', 'Input tokens'], ['outputTokens', 'Output tokens'], ['cacheReadTokens', 'Cache read'],
  ['cacheWriteTokens', 'Cache write'],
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

function MetricValue({metricKey, summary, baseline}: {
  metricKey: keyof ActivityMetrics; summary: ActivitySummary; baseline?: ActivitySummary;
}) {
  const metric = summary.session[metricKey];
  if (metric.value === undefined) return <Text color="secondary" aria-label="Not reported">—</Text>;
  const value = metricKey === 'wallMs' || metricKey === 'stepMs'
    ? formatTimelineDuration(metric.value) : numberFormat.format(metric.value);
  const comparison = baseline && compareActivityMetric(metricKey, summary, baseline);
  const delta = metric.coverage === 'partial' ? 'Partial'
    : comparison?.kind === 'delta' ? percentFormat.format(comparison.percent / 100)
      : comparison?.kind === 'accounting' ? 'Not comparable'
        : comparison?.kind === 'coverage' ? 'Incomplete baseline' : undefined;
  return <HStack gap={2} hAlign="end" vAlign="center" wrap="wrap" className="activity-value">
    <Text weight="semibold" hasTabularNumbers>{value}</Text>
    {delta && <Text color="secondary" className="activity-delta" data-change={comparison?.kind === 'delta' && comparison.percent !== 0}
      hasTabularNumbers>{delta}</Text>}
  </HStack>;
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

  const columns = slots.filter(slot => selection[slot] !== null);
  return <VStack gap={4} aria-label="Session comparison">
    <HStack gap={3} className="activity-choices">
      {slots.map(slot => {
        const id = selection[slot];
        const options = sessions.filter(session => !selection.includes(session.id) || session.id === id)
          .map(session => ({value: session.id, label: session.title, description: harnessNames[session.harness] ?? session.harness}));
        return <VStack key={slot}>
          <Selector label={`Session ${slot + 1}`} value={id ?? noSelection} size="sm" width="100%"
            hasSearch={options.length > 8} onChange={value => chooseSession(slot, value)} options={[
              {value: noSelection, label: slot === 2 ? 'No third session' : 'Choose a session'},
              ...(id !== null && !resolved[slot] ? [{value: id, label: 'Unavailable session', disabled: true}] : []),
              ...options,
            ]} />
        </VStack>;
      })}
      <VStack>
        <Selector label="Baseline" value={baselineId ?? noSelection} size="sm" width="100%" isDisabled={!comparing}
          options={[{value: noSelection, label: 'Choose a baseline'}, ...baselineOptions]}
          onChange={value => setBaselineId(value && value !== noSelection ? value : null)} />
      </VStack>
    </HStack>
    {!comparing ? <Text role="status">Choose two or three local sessions to compare.</Text> : <>
      {baselineUnavailable ? <Text role="status">The selected baseline is unavailable. Choose another baseline.</Text>
        : baselineId === null ? <Text role="status">Choose a baseline to see percentage differences.</Text> : null}
      <table className="activity-matrix" aria-label="Recorded session metrics">
        <thead><tr>
          <th scope="col"><Text weight="semibold">Metric</Text></th>
          {columns.map(slot => {
            const session = resolved[slot];
            const {summary, error, retry} = timelines[slot];
            const source = summary?.harness || session?.harness;
            const isBaseline = baselineId === selection[slot];
            return <th key={slot} scope="col" data-activity-comparison-session={slot} data-baseline={isBaseline}>
              <VStack gap={1} hAlign="end">
                <Text className="activity-column-label" weight="semibold" maxLines={2}>
                  {session?.title || `Session ${slot + 1}`}
                </Text>
                {!session || error ? <>
                  <Text role="status">Unavailable</Text>
                  {session && <Button label="Retry" size="sm" variant="secondary" onClick={retry} />}
                </> : <>
                  <HStack gap={1} vAlign="center" hAlign="end" wrap="wrap">
                    <Text color="secondary">{isBaseline ? 'Baseline · ' : ''}{source ? harnessNames[source] ?? source : 'Harness not reported'}</Text>
                    <Button label="Open" aria-label={`Open timeline for ${session.title}`} size="sm" variant="ghost"
                      tooltip={`Open ${session.title}`} onClick={() => onOpenTimeline(session.id)} />
                  </HStack>
                  {!summary && <Text role="status">Loading…</Text>}
                </>}
              </VStack>
            </th>;
          })}
        </tr></thead>
        <tbody>{comparisonMetrics.map(([key, label]) => <tr key={key} data-metric={key}>
          <th scope="row"><Text>{label}</Text></th>
          {columns.map(slot => {
            const {summary} = timelines[slot];
            const isBaseline = baselineId === selection[slot];
            return <td key={slot} data-slot={slot} data-baseline={isBaseline}>
              {summary && <MetricValue metricKey={key} summary={summary} baseline={isBaseline ? undefined : baseline} />}
            </td>;
          })}
        </tr>)}</tbody>
      </table>
      <Text color="secondary">— Not reported. Differences require complete, comparable readings and a nonzero baseline.</Text>
    </>}
  </VStack>;
}
