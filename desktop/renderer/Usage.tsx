import {useEffect, useId, useRef, useState, useSyncExternalStore, type SVGProps} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack, StackItem} from '@astryxdesign/core/Layout';
import {ProgressBar} from '@astryxdesign/core/ProgressBar';
import {Text} from '@astryxdesign/core/Text';
import {USAGE_REFRESH_MS, type SessionUsage, type UsageAccount, type UsageLimit, type UsageMode, type UsageProvider, type UsageReport} from '../shared/usage';
import {isStale, percent, reportedAge, resetCaption, selectedAccount, usageAccounts, usagePeaks, usageWindows, type UsagePeaks, type UsageSelection} from './usageModel';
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
    // A failed omp report can still carry providers read independently (Antigravity): keep the
    // last good report and refresh just those providers in it.
    const fresh = result.reportError ? result.providers : [];
    const lastGood = !result.reportError ? result : fresh.length === 0 ? previous.lastGood : {
      ...(previous.lastGood ?? result), reportError: null,
      providers: [...(previous.lastGood?.providers ?? []).filter(old => !fresh.some(provider => provider.id === old.id)), ...fresh],
    };
    update({[mode]: {loading: false, current: result, lastGood, receivedAt: Date.now()}});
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
  return <ProgressBar label={label} data-omgui-meter="" isLabelHidden value={Math.min(fraction, 1) * 100}
    formatValueLabel={() => percent(fraction)}
    variant={fraction >= 0.8 ? 'error' : fraction >= 0.5 ? 'warning' : 'neutral'} />;
}

function CompactMeters({peaks, now, stale = false}: {peaks: UsagePeaks; now: number; stale?: boolean}) {
  return <HStack className="usage-compact-meters" gap={2} paddingInline={2} role="group" aria-label="Highest reported usage per window">
    {usageWindows.map(window => {
      const peak = peaks[window];
      const period = window === '5h' ? '5-hour' : '7-day';
      const lastReported = peak?.fallbackAt !== undefined ? `, last reported ${reportedAge(peak.fallbackAt, now)}`
        : stale || peak?.stale ? ', last reported' : '';
      const label = peak === null ? `${period} usage not reported` : `${period} usage: ${percent(peak.fraction)}${lastReported}`;
      return <VStack key={window} gap={0.5} className="usage-meter">
        <Text type="supporting" color="secondary" hasTabularNumbers textWrap="nowrap" aria-label={label}>
          {window} {peak === null ? '—' : percent(peak.fraction)}{peak && (stale || peak.stale) ? '*' : ''}
        </Text>
        {peak && <Meter fraction={peak.fraction} label={label} />}
      </VStack>;
    })}
  </HStack>;
}

// Lucide glyph (ISC).
function GaugeIcon(props: SVGProps<SVGSVGElement>) {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" {...props}>
    <path d="m12 14 4-4M3.34 19a10 10 0 1 1 17.32 0" />
  </svg>;
}

function ProviderSummary({provider, now, stale, onOpen}: {
  provider: UsageProvider; now: number; stale: boolean; onOpen: (selection?: UsageSelection) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const accountsId = useId();
  return <VStack gap={0.5} className="usage-sidebar-provider" data-provider={provider.id}>
    {provider.accounts.length > 0
      ? <Button label={provider.name} size="sm" variant="ghost" className="usage-row-control"
          aria-expanded={expanded} aria-controls={accountsId} onClick={() => setExpanded(value => !value)}
          endContent={<Icon className="usage-row-chevron" icon={expanded ? 'chevronDown' : 'chevronRight'} size="xsm" color="secondary" />} />
      : <StackItem className="usage-provider-name"><Text type="label">{provider.name}</Text></StackItem>}
    <CompactMeters peaks={usagePeaks(provider.accounts, now)} now={now} stale={stale} />
    <section id={accountsId} hidden={!expanded} className="usage-sidebar-accounts" aria-label={`${provider.name} accounts`}>
      {expanded && provider.accounts.map((account, index) => <VStack key={index} gap={0.5} className="usage-sidebar-account">
        <Button label={account.label} size="sm" variant="ghost" className="usage-row-control" aria-haspopup="dialog"
          endContent={<Icon className="usage-row-chevron" icon="chevronRight" size="xsm" color="secondary" />}
          onClick={() => onOpen({provider, account})} />
        <CompactMeters peaks={usagePeaks([account], now)} now={now} stale={stale} />
      </VStack>)}
    </section>
  </VStack>;
}

export function UsageSummary({onOpen, onAccounts, compact}: {
  onOpen: (selection?: UsageSelection) => void; onAccounts: () => void; compact?: boolean;
}) {
  const {history, live, now} = useUsage('history');
  const [expanded, setExpanded] = useState(true);
  const providersId = useId();
  const showLive = live.current && !live.current.reportError && (live.receivedAt ?? 0) + USAGE_REFRESH_MS > now;
  const report = showLive ? live.current : history.lastGood ?? live.lastGood;
  const providers = report?.providers;
  const error = history.current?.reportError;
  const stale = !showLive && (!!error || (!history.lastGood && !!live.lastGood));
  const showMeters = (live.receivedAt ?? 0) > (history.receivedAt ?? 0) ? live.current?.showSummary : history.current?.showSummary;
  const peaks = usagePeaks(usageAccounts(report), now);
  const anyStale = peaks['5h']?.stale || peaks['7d']?.stale;
  const caption = stale && providers?.length ? 'Last reported usage' : !showLive && error ? 'Usage unavailable'
    : !report ? 'Reading usage…' : !providers?.length ? 'No reported subscriptions'
    : anyStale ? '* Last reported usage' : null;
  const recorded = !showLive && !caption;
  if (compact) {
    const peak = peaks['5h'] ?? peaks['7d'];
    return <Button label="Usage" variant="ghost" icon={<Icon icon={GaugeIcon} />} aria-haspopup="dialog" onClick={() => onOpen()}
      endContent={showMeters !== false && peak ? <Text type="supporting" color="secondary" hasTabularNumbers>
        {peaks['5h'] ? '5h' : '7d'} · {percent(peak.fraction)}{peak.stale || stale ? ' · Last reported' : ''}
      </Text> : undefined} />;
  }
  return <VStack gap={1} className="usage-summary">
    <HStack gap={1} align="center" wrap="wrap" className="usage-header">
      <StackItem size="fill" className="usage-toggle-item">
        <Button label="Usage" size="sm" width="100%" variant="ghost" className="usage-row-control usage-toggle"
          aria-expanded={expanded} aria-controls={providersId} onClick={() => setExpanded(value => !value)}
          tooltip={recorded ? 'Recorded usage' : undefined}
          icon={<Icon icon={GaugeIcon} />}
          endContent={<Icon className="usage-row-chevron" icon={expanded ? 'chevronDown' : 'chevronRight'} size="xsm" color="secondary" />}>
          <Text type="inherit" weight="semibold">Usage</Text>
        </Button>
      </StackItem>
      <Button label="Details" size="sm" variant="ghost" className="usage-details" aria-haspopup="dialog" onClick={() => onOpen()} />
      <Button label="Accounts" size="sm" variant="ghost" className="usage-details" aria-haspopup="dialog" onClick={onAccounts} />
    </HStack>
    {showMeters !== false && <CompactMeters peaks={peaks} now={now} stale={stale} />}
    <section id={providersId} hidden={!expanded || !providers?.length} aria-label="Usage providers">
      {expanded && providers?.length ? <VStack gap={1} isScrollable className="usage-sidebar-providers">
        {providers.map(provider => <ProviderSummary key={provider.id} provider={provider} now={now} stale={stale} onOpen={onOpen} />)}
      </VStack> : null}
    </section>
    {caption && <Text type="supporting" color="secondary" role="status" className="usage-summary-note">{caption}</Text>}
  </VStack>;
}

function LimitRow({limit, now, stale}: {limit: UsageLimit; now: number; stale: boolean}) {
  const {label, fraction, resetsAt, reportedAt} = limit;
  const lastReported = limit.stale && reportedAt !== null ? ` · last reported ${reportedAge(reportedAt, now)}`
    : stale || isStale(limit, now) ? ' · last reported' : '';
  const amount = fraction === null ? 'Not reported' : `${percent(fraction)} used${lastReported}`;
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
  const {status, savedResets, usableResets, resetTarget, resetExpiresAt, resetUnavailable} = account;
  const reported = status === 'report' || status === 'unlinked-report';
  const resetLabel = savedResets === 0 ? 'No saved resets' : `${savedResets} saved ${savedResets === 1 ? 'reset' : 'resets'}${usableResets ? `, ${usableResets} usable now` : ''}`;
  const canRedeem = usableResets > 0 && !stale && !recorded && !!resetTarget && resetExpiresAt !== undefined && now < resetExpiresAt;
  const reason = usableResets === 0 ? null : stale || recorded || resetUnavailable === 'refresh-required' ||
    (resetExpiresAt !== undefined && now >= resetExpiresAt) ? 'Refresh usage to check whether this reset is still available.'
    : !canRedeem ? 'This report has no valid credential ID for a reset. Refresh usage or sign in again.' : null;
  const busy = canRedeem && resetTarget === spending;
  return <VStack gap={2} className="usage-account" aria-current={selected || undefined}>
    <HStack gap={2} align="center" justify="between">
      <VStack gap={0.5}>
        {selected && <Text type="supporting" color="accent">Selected account</Text>}
        <Text as="h3" tabIndex={selected ? -1 : undefined}>{account.label}</Text>
        {status === 'unlinked-report' && <Text type="supporting" color="secondary">Unlinked quota report</Text>}
        {status === 'unlinked-sign-in' && <Text type="supporting" color="secondary">Unlinked sign-in</Text>}
        {reported && (!recorded || usableResets > 0) && <Text type="supporting" color="secondary">{resetLabel}</Text>}
        {reported && reason && <Text type="supporting" color="secondary">{reason}</Text>}
      </VStack>
      {canRedeem && resetTarget && <Button label={busy ? 'Using…' : 'Use a reset'} size="sm" isLoading={busy}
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

function SessionTotals({session, revision}: {session: string | null; revision: number}) {
  const [reading, setReading] = useState<{id: string; revision: number; usage?: SessionUsage; error?: boolean} | null>(null);
  useEffect(() => {
    if (!session) return;
    let active = true;
    void window.omgui.sessionUsage(session).then(
      usage => { if (active) setReading({id: session, revision, usage}); },
      () => { if (active) setReading({id: session, revision, error: true}); },
    );
    return () => { active = false; };
  }, [session, revision]);
  if (!session) return <Text type="supporting" color="secondary">Select a session to see its spend and tokens.</Text>;
  const current = reading?.id === session && reading.revision === revision ? reading : null;
  if (current?.error) return <Text role="alert">Could not read saved session usage.</Text>;
  if (!current?.usage) return <Text role="status">Reading saved session usage…</Text>;
  const {cost, tokens} = current.usage;
  const amount = cost.value === null ? 'Not reported' : `$${cost.value.toFixed(4)}${cost.partial ? ' (partial)' : ''}`;
  const count = tokens.value === null ? 'Not reported' : `${tokens.value.toLocaleString()}${tokens.partial ? ' (partial)' : ''}`;
  return <Text>Session · {amount} · {count} tokens</Text>;
}

const updatedTime = new Intl.DateTimeFormat(undefined, {dateStyle: 'medium', timeStyle: 'short'});

export function UsagePanel({selection, session = null, revision = 0}: {selection?: UsageSelection; session?: string | null; revision?: number}) {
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
    <SessionTotals session={session} revision={revision} />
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
