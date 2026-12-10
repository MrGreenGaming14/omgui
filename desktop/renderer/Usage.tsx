import {useEffect, useRef, useState, useSyncExternalStore} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack, StackItem} from '@astryxdesign/core/Layout';
import {ProgressBar} from '@astryxdesign/core/ProgressBar';
import {Text} from '@astryxdesign/core/Text';
import {USAGE_REFRESH_MS, type UsageAccount, type UsageLimit, type UsageMode, type UsageProvider, type UsageReport} from '../shared/usage';
import {isStale, percent, resetCaption, selectedAccount, usageAccounts, usagePeaks, usageWindows, type UsagePeaks, type UsageSelection} from './usageModel';
import './usage.css';

interface Reading {
  loading: boolean;
  current?: UsageReport;
  lastGood?: UsageReport;
  receivedAt?: number;
}
interface Snapshot {
  history: Reading;
  live: Reading;
  now: number;
  spending?: string;
  resetError?: string;
}

let snapshot: Snapshot = {history: {loading: false}, live: {loading: false}, now: 0};
const listeners = new Set<() => void>();
const inFlight: Partial<Record<UsageMode, Promise<void>>> = {};
const viewers = {history: 0, live: 0};
const timers: Partial<Record<UsageMode, number>> = {};
let clock: number | undefined;

function update(changes: Partial<Snapshot>) {
  snapshot = {...snapshot, ...changes, now: Date.now()};
  for (const notify of listeners) notify();
}
function subscribe(notify: () => void) {
  listeners.add(notify);
  if (clock === undefined) clock = window.setInterval(() => update({}), 60_000);
  return () => {
    listeners.delete(notify);
    if (!listeners.size) { window.clearInterval(clock); clock = undefined; }
  };
}
function readSnapshot() { return snapshot; }

function refresh(mode: UsageMode, force = false) {
  if (inFlight[mode]) return inFlight[mode];
  update({[mode]: {...snapshot[mode], loading: true}});
  const work = async () => {
    let result: UsageReport;
    try {
      result = await window.omgui.usageReport(mode, force);
    } catch {
      result = {generatedAt: null, providers: [], showSummary: snapshot[mode].current?.showSummary ?? true, reportError: 'Could not read usage.'};
    }
    const previous = snapshot[mode];
    update({[mode]: {
      loading: false, current: result,
      lastGood: result.reportError ? previous.lastGood : result,
      receivedAt: Date.now(),
    }});
  };
  const pending = work().finally(() => { delete inFlight[mode]; });
  inFlight[mode] = pending;
  return pending;
}

function useUsage(mode: UsageMode) {
  const value = useSyncExternalStore(subscribe, readSnapshot);
  useEffect(() => {
    if (viewers[mode]++ === 0) {
      void refresh(mode);
      timers[mode] = window.setInterval(() => { void refresh(mode); }, USAGE_REFRESH_MS);
    }
    return () => {
      if (--viewers[mode] === 0) { window.clearInterval(timers[mode]); delete timers[mode]; }
    };
  }, [mode]);
  return value;
}

async function redeem(ticket: string) {
  if (snapshot.spending) return;
  update({spending: ticket, resetError: undefined});
  try {
    await window.omgui.usageRedeemReset(ticket);
  } catch {
    update({resetError: 'Could not use a reset. Refresh usage before trying again.'});
  } finally {
    await refresh('live', true);
    if (viewers.history) void refresh('history');
    update({spending: undefined});
  }
}

function Meter({fraction, label}: {fraction: number; label: string}) {
  return <ProgressBar label={label} isLabelHidden value={Math.min(fraction, 1) * 100}
    formatValueLabel={() => percent(fraction)}
    variant={fraction >= 1 ? 'error' : fraction >= 0.5 ? 'warning' : 'neutral'} />;
}

function CompactMeters({peaks, stale = false}: {peaks: UsagePeaks; stale?: boolean}) {
  return <HStack className="usage-compact-meters" gap={2} aria-label="Highest reported usage per window">
    {usageWindows.map(window => {
      const peak = peaks[window];
      const period = window === '5h' ? '5-hour' : '7-day';
      const label = peak === null ? `${period} usage not reported` : `${period} usage: ${percent(peak.fraction)}${stale || peak.stale ? ', last reported' : ''}`;
      return <VStack key={window} gap={0.5} className="usage-meter">
        <Text type="supporting" color="secondary" aria-label={label}>{window} {peak === null ? '—' : percent(peak.fraction)}{peak && (stale || peak.stale) ? '*' : ''}</Text>
        {peak && <Meter fraction={peak.fraction} label={label} />}
      </VStack>;
    })}
  </HStack>;
}

const chevron = <svg width="1em" height="1em" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true"><path d="m4 6 4 4 4-4" /></svg>;

export function UsageSummary({onOpen}: {onOpen: (selection?: UsageSelection) => void}) {
  const {history, live, now} = useUsage('history');
  const [expanded, setExpanded] = useState(false);
  const showLive = live.current && !live.current.reportError && (live.receivedAt ?? 0) + USAGE_REFRESH_MS > now;
  const report = showLive ? live.current : history.lastGood ?? live.lastGood;
  const error = history.current?.reportError;
  const stale = !showLive && (!!error || (!history.lastGood && !!live.lastGood));
  const showMeters = (live.receivedAt ?? 0) > (history.receivedAt ?? 0) ? live.current?.showSummary : history.current?.showSummary;
  const peaks = usagePeaks(usageAccounts(report), now);
  const anyStale = peaks['5h']?.stale || peaks['7d']?.stale;
  const caption = stale && report?.providers.length ? 'Last reported usage' : !showLive && error ? 'Usage unavailable'
    : !report ? 'Reading usage…' : report.providers.length === 0 ? 'No reported subscriptions'
    : anyStale ? '* Last reported usage' : !showLive ? 'Recorded usage' : null;
  return <VStack gap={1} className="usage-summary">
    <HStack gap={1} align="center">
      <StackItem size="fill"><Button label="Usage" aria-label="Usage" size="sm" width="100%" variant="ghost" onClick={() => onOpen()} /></StackItem>
      {report && report.providers.length > 0 && <Button label={expanded ? 'Hide usage providers' : 'Show usage providers'} isIconOnly icon={chevron}
        aria-expanded={expanded} size="sm" variant="ghost" onClick={() => setExpanded(value => !value)} />}
    </HStack>
    {showMeters !== false && <CompactMeters peaks={peaks} stale={stale} />}
    {caption && <Text type="supporting" color="secondary" className="usage-summary-note">{caption}</Text>}
    {expanded && report && <VStack gap={1} className="usage-sidebar-providers">
      {report.providers.map(provider => <details key={provider.id} className="usage-sidebar-provider">
        <summary><Text type="supporting">{provider.name}</Text></summary>
        <CompactMeters peaks={usagePeaks(provider.accounts, now)} stale={stale} />
        {provider.accounts.map((account, index) => <VStack key={index} gap={0.5} className="usage-sidebar-account">
          <Button label={account.label} size="sm" variant="ghost" onClick={() => onOpen({provider, account})} />
          <CompactMeters peaks={usagePeaks([account], now)} stale={stale} />
        </VStack>)}
      </details>)}
    </VStack>}
  </VStack>;
}

function LimitRow({limit, now, stale}: {limit: UsageLimit; now: number; stale: boolean}) {
  const {label, fraction, resetsAt} = limit;
  const lastReported = stale || isStale(limit, now);
  const amount = fraction === null ? 'Not reported' : `${percent(fraction)} used${lastReported ? ' · last reported' : ''}`;
  return <VStack gap={0.5} className="usage-limit">
    <HStack gap={2} justify="between" align="center">
      <Text>{label}</Text>
      <Text type="supporting" color="secondary">{amount}</Text>
    </HStack>
    {fraction !== null && <Meter fraction={fraction} label={`${label}: ${amount}`} />}
    {resetsAt !== null && <Text type="supporting" color="secondary">{resetCaption(resetsAt, now)}</Text>}
  </VStack>;
}

function AccountRow({account, now, spending, stale, recorded, selected = false}: {
  account: UsageAccount; now: number; spending?: string; stale: boolean; recorded: boolean; selected?: boolean;
}) {
  const {status, savedResets, usableResets, resetTarget} = account;
  const reported = status === 'report' || status === 'unlinked-report';
  const resetLabel = savedResets === 0 ? 'No saved resets' : `${savedResets} saved ${savedResets === 1 ? 'reset' : 'resets'}${usableResets ? `, ${usableResets} usable now` : ''}`;
  const busy = resetTarget !== null && resetTarget === spending;
  return <VStack gap={2} className="usage-account" aria-current={selected || undefined}>
    <HStack gap={2} align="center" justify="between">
      <VStack gap={0.5}>
        {selected && <Text type="supporting" color="accent">Selected account</Text>}
        <Text as="h3" tabIndex={selected ? -1 : undefined}>{account.label}</Text>
        {status === 'unlinked-report' && <Text type="supporting" color="secondary">Unlinked quota report</Text>}
        {status === 'unlinked-sign-in' && <Text type="supporting" color="secondary">Unlinked sign-in</Text>}
        {reported && !recorded && <Text type="supporting" color="secondary">{resetLabel}</Text>}
      </VStack>
      {resetTarget && !stale && <Button label={busy ? 'Using…' : 'Use a reset'} size="sm" isLoading={busy}
        isDisabled={!!spending && !busy} clickAction={() => redeem(resetTarget)} />}
    </HStack>
    {account.limits.length === 0 && <Text type="supporting" color="secondary">Quota not reported</Text>}
    {account.limits.map((limit, index) => <LimitRow key={index} limit={limit} now={now} stale={stale} />)}
  </VStack>;
}

function Providers({providers, now, spending, stale = false, recorded = false, selection, selected}: {
  providers: UsageProvider[]; now: number; spending?: string; stale?: boolean; recorded?: boolean;
  selection?: UsageSelection; selected?: UsageAccount;
}) {
  return <VStack gap={2}>
    {providers.map(provider => {
      const unlinked = provider.accounts.some(account => account.status.startsWith('unlinked-'));
      const count = provider.accounts.length;
      return <details key={provider.id} className="usage-provider" open={!selection || selection.provider.id === provider.id}>
        <summary><Text>{provider.name} · {unlinked ? 'accounts and unlinked entries' : `${count} ${count === 1 ? 'account' : 'accounts'}`}</Text></summary>
        {provider.accounts.map((account, index) => <AccountRow key={index} account={account} selected={account === selected} now={now} spending={spending} stale={stale} recorded={recorded} />)}
        {provider.capacity && <Text type="supporting" color="secondary" className="usage-capacity">Pooled capacity: {provider.capacity}</Text>}
      </details>;
    })}
  </VStack>;
}

const updatedTime = new Intl.DateTimeFormat(undefined, {dateStyle: 'medium', timeStyle: 'short'});

export function UsagePanel({selection}: {selection?: UsageSelection}) {
  const panel = useRef<HTMLDivElement>(null);
  const didFocus = useRef(false);
  const {live, history, now, spending, resetError} = useUsage('live');
  const report = live.current;
  const failed = !!report?.reportError;
  const fallback = failed ? live.lastGood ?? history.lastGood : !report ? history.lastGood : undefined;
  const updated = !failed && report?.generatedAt != null ? `Updated ${updatedTime.format(report.generatedAt)}` : '';
  const source = fallback ?? report;
  const selected = selection && selectedAccount(selection, source);
  // A historical row need not be identifiable in live inventory. Preserve the
  // clicked reading as recorded rather than treating a different row as current.
  const unmatched = selection && !selected;
  const selectionView = unmatched ? 'snapshot' : fallback ? 'recorded' : 'current';
  useEffect(() => {
    if (!selection) return;
    // Wait for the containing Astryx dialog to finish opening before focusing.
    const frame = requestAnimationFrame(() => {
      // Switching to fresh readings can replace a focused heading. Restore it
      // only if focus was lost, not after the user moved on to another control.
      if (didFocus.current && document.activeElement !== document.body) return;
      const heading = panel.current?.querySelector<HTMLElement>('.usage-account[aria-current] h3');
      heading?.focus({preventScroll: true});
      heading?.scrollIntoView({block: 'nearest'});
      didFocus.current = !!heading;
    });
    return () => cancelAnimationFrame(frame);
  }, [selection, selectionView]);
  return <VStack ref={panel} gap={3} className="usage-panel">
    <HStack gap={2} align="center" justify="between">
      <Text type="supporting" color="secondary" role="status">{live.loading || !report ? 'Reading subscriptions and usage…' : updated}</Text>
      <Button label="Refresh" size="sm" isLoading={live.loading} isDisabled={!!spending} onClick={() => { void refresh('live', true); }} />
    </HStack>
    {resetError && <Text role="alert" className="usage-error">{resetError}</Text>}
    {report?.reportError && <Text role="alert" className="usage-error">{report.reportError}</Text>}
    {report && !failed && report.providers.length === 0 && <Text color="secondary">No subscriptions or usage reported.</Text>}
    {unmatched && <section aria-label="Selected recorded account" className="usage-recorded">
      <Text>{selection.provider.name} · Last reported usage</Text>
      <Text type="supporting">This account could not be identified in the current report.</Text>
      <AccountRow account={selection.account} now={now} stale recorded selected />
    </section>}
    {report && <Providers providers={report.providers} now={now} spending={spending} selection={selection} selected={!fallback ? selected : undefined} />}
    {fallback && fallback.providers.length > 0 && <section aria-label="Last reported usage" className="usage-recorded">
      <VStack gap={2}>
        <Text as="h3">Last reported usage</Text>
        <Providers providers={fallback.providers} now={now} selection={selection} selected={selected} stale recorded />
      </VStack>
    </section>}
  </VStack>;
}
