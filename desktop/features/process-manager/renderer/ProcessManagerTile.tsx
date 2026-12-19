import {client} from './client';
import {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Badge} from '@astryxdesign/core/Badge';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {ProgressBar} from '@astryxdesign/core/ProgressBar';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Selector} from '@astryxdesign/core/Selector';
import {Heading, Text} from '@astryxdesign/core/Text';
import {PROCESS_MANAGER_REFRESH_MS} from '../shared/processManager';
import type {ProcessManagerApi, RustSharingStatus, WorkloadMemorySample, WorkloadGroup, WorkloadSnapshot, WorkloadStopTicket} from '../shared/api';
import {
  defaultSortDirection,
  filterWorkloadRows,
  formatAdmission,
  formatBytes,
  formatCgroupPressure,
  formatCpuPercent,
  formatEventsSummary,
  formatLargestWorkload,
  formatPressureDetails,
  formatPressureSummary,
  groupCpuPercent,
  groupStateTone,
  ownerKindLabel,
  sortWorkloadRows,
  type OwnerFilter,
  type ProcessSortKey,
  type SortDirection,
  type WorkloadRow,
  type WorkloadTone,
} from './processManagerModel';
import './processManager.css';

function errorMessage(error: unknown): string {
  return error instanceof Error && error.message ? error.message : String(error);
}

function toneClass(tone: WorkloadTone): string {
  switch (tone) {
    case 'normal':
      return 'process-manager-tone-ok';
    case 'warn':
      return 'process-manager-tone-warn';
    case 'danger':
      return 'process-manager-tone-danger';
    case 'muted':
      return 'process-manager-tone-muted';
  }
}

const sortOptions: {value: ProcessSortKey; label: string}[] = [
  {value: 'cpu', label: 'CPU'},
  {value: 'memory', label: 'Charged memory'},
  {value: 'tasks', label: 'Tasks'},
  {value: 'group', label: 'Group'},
  {value: 'label', label: 'Name'},
];

const windowsSortOptions = sortOptions.map(item => item.value === 'tasks' ? {...item, label: 'Processes'}
  : item.value === 'memory' ? {...item, label: 'Private commit'} : item);

const ownerFilterOptions: {value: OwnerFilter; label: string}[] = [
  {value: 'all', label: 'All'},
  {value: 'session', label: 'Sessions'},
  {value: 'terminal', label: 'Terminals'},
  {value: 'job', label: 'Jobs'},
];

const sharingLabels = {
  off: 'Off',
  ready: 'Ready · no active route',
  active: 'Active',
  unavailable: 'Unavailable',
};

function RustSharing({result, api, refresh}: {
  result: PromiseSettledResult<RustSharingStatus>;
  api: ProcessManagerApi;
  refresh: (force: boolean) => Promise<void>;
}) {
  const [pending, setPending] = useState<'trust' | number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const status = result.status === 'fulfilled' ? result.value : null;
  const state = status?.state ?? 'unavailable';

  async function review(action: 'trust' | number) {
    if (pending !== null) return;
    setPending(action);
    setError(null);
    try {
      if (action === 'trust') await api.processManagerRustTrust();
      else await api.processManagerRustRevoke(action);
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      setPending(null);
      void refresh(true);
    }
  }

  return (
    <VStack as="section" aria-label="Rust sharing" gap={1}>
      <HStack align="center" justify="between" gap={2} wrap="wrap">
        <HStack align="center" gap={2} wrap="wrap">
          <Text as="h3" type="label" weight="semibold">Rust sharing</Text>
          <Text role="status" weight="semibold"
            className={toneClass(state === 'active' ? 'normal' : state === 'unavailable' ? 'warn' : 'muted')}>
            {sharingLabels[state]}
          </Text>
          {status && <Text type="supporting" hasTabularNumbers>Servers: {status.servers} · Consumers: {status.consumers}</Text>}
        </HStack>
        <Button label="Trust workspace…" size="sm" isLoading={pending === 'trust'}
          isDisabled={!status || status.environmentOverride || pending !== null}
          onClick={() => void review('trust')} />
      </HStack>
      <Text type="supporting" wordBreak="break-word">
        {result.status === 'rejected' ? errorMessage(result.reason) : result.value.reason}
      </Text>
      {error && <Text type="supporting" role="alert" className="process-manager-tone-danger">{error}</Text>}
      {status && (
        <Text type="supporting" color="secondary">
          {status.environmentOverride
            ? 'To use saved trust, unset OMGUI_BROKER_RUST_ANALYZER and restart. Revoking saved trust does not disable the override.'
            : 'Choose a workspace and the toolchain’s rust-analyzer, not a rustup proxy. Trust persists until revoked. Start a new local Full-access OMP session with interop enabled.'}
          {' '}Indexing can run Cargo build scripts and procedural macros.
        </Text>
      )}
      {status?.executable && <Text type="supporting" wordBreak="break-word">Executable: {status.executable}</Text>}
      {status && status.workspaces.length > 0 && (
        <>
          <Text type="supporting" color="secondary">
            Saved workspaces · Revoke all before changing the executable or its hash.
          </Text>
          <List density="compact" edge="flush" hasDividers>
            {status.workspaces.map((workspace, index) => (
              <ListItem key={workspace} label={<Text type="supporting" wordBreak="break-word">{workspace}</Text>}
                endContent={<Button label="Revoke…" aria-label={`Revoke trust for ${workspace}`} size="sm" variant="ghost"
                  isLoading={pending === index} isDisabled={pending !== null} onClick={() => void review(index)} />} />
            ))}
          </List>
        </>
      )}
    </VStack>
  );
}

const sampleTime = new Intl.DateTimeFormat(undefined, {dateStyle: 'short', timeStyle: 'medium'});
const previewCount = 2;

function RecentMemory({samples}: {samples: WorkloadMemorySample[]}) {
  const [expanded, setExpanded] = useState(false);
  const visible = !expanded && samples.length > previewCount ? samples.slice(0, previewCount) : samples;
  return (
    <VStack as="section" aria-label="Recent memory peaks" gap={1}>
      <HStack align="center" justify="between" wrap="wrap" gap={2}>
        <Text as="h3" type="label" weight="semibold">Recent memory peaks</Text>
        {samples.length > previewCount && (
          <Button label={expanded ? 'Show fewer' : `Show all ${samples.length}`} size="sm" variant="ghost"
            aria-expanded={expanded} onClick={() => setExpanded(!expanded)} />
        )}
      </HStack>
      <Text type="supporting" color="secondary">
        Highest sampled resident memory per group. Classes are measured together. Shared pages may count more than once.
      </Text>
      <List density="compact" edge="flush" hasDividers>
        {visible.map(row => (
          <ListItem key={row.groupId}
            label={
              <HStack gap={2} wrap="wrap" align="center">
                <Text weight="semibold" hasTabularNumbers>
                  Group #{row.groupId} · {row.exited ? 'Exited' : 'Active'} · {formatBytes(row.peakBytes)} RSS
                </Text>
                <Text type="supporting" color="secondary" hasTabularNumbers>{sampleTime.format(row.sampledAtUnixMs)}</Text>
              </HStack>
            }
            description={
              <Text type="supporting" hasTabularNumbers>
                Analyzer {formatBytes(row.analyzerBytes)} · Compiler {formatBytes(row.compilerBytes)} · Agent {formatBytes(row.agentBytes)} · Other {formatBytes(row.otherBytes)}
              </Text>
            } />
        ))}
      </List>
    </VStack>
  );
}

export function ProcessManagerTile({
  isVisible,
  isDetached,
  api,
}: {
  isVisible: boolean;
  isDetached: boolean;
  api?: ProcessManagerApi;
}) {
  const backend = api ?? client();
  const [sample, setSample] = useState<WorkloadSnapshot | null>(null);
  const [rust, setRust] = useState<PromiseSettledResult<RustSharingStatus> | null>(null);
  const [previous, setPrevious] = useState<WorkloadSnapshot | null>(null);
  const [sampleError, setSampleError] = useState<string | null>(null);
  const [controlError, setControlError] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [pendingGroupId, setPendingGroupId] = useState<string | null>(null);
  const [stopConfirm, setStopConfirm] = useState<WorkloadStopTicket | null>(null);
  const [stopping, setStopping] = useState(false);
  const [ownerFilter, setOwnerFilter] = useState<OwnerFilter>('all');
  const [sortBy, setSortBy] = useState<ProcessSortKey>('cpu');
  const [sortDir, setSortDir] = useState<SortDirection>('desc');

  const mounted = useRef(true);
  const requestSeq = useRef(0);
  const inFlight = useRef(false);
  const sampleRef = useRef<WorkloadSnapshot | null>(null);
  sampleRef.current = sample;

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const refresh = useCallback(async (force = false) => {
    if (inFlight.current && !force) return;
    const seq = ++requestSeq.current;
    inFlight.current = true;
    setRefreshing(true);
    try {
      const [snapshot, sharing] = await Promise.allSettled([
        backend.processManagerSnapshot(), backend.processManagerRustStatus(),
      ]);
      if (!mounted.current || seq !== requestSeq.current) return;
      setRust(sharing);
      if (snapshot.status === 'rejected') throw snapshot.reason;
      const next = snapshot.value;
      setPrevious(sampleRef.current);
      setSample(next);
      setSampleError(null);
      setStopConfirm(current => {
        if (!current) return null;
        const stillActive =
          next.protection.kind === 'active' &&
          next.groups.some(group => group.id === current.groupId && group.usage.tasks > 0);
        return stillActive ? current : null;
      });
    } catch (error) {
      if (!mounted.current || seq !== requestSeq.current) return;
      setSampleError(errorMessage(error));
    } finally {
      if (seq === requestSeq.current) {
        inFlight.current = false;
        if (mounted.current) setRefreshing(false);
      }
    }
  }, [backend]);

  useEffect(() => {
    if (!isVisible) return;
    let disposed = false;
    let timer: number | undefined;

    const schedule = () => {
      window.clearTimeout(timer);
      if (disposed || document.hidden) return;
      timer = window.setTimeout(() => {
        if (disposed || document.hidden) return;
        void refresh().finally(() => {
          if (!disposed) schedule();
        });
      }, PROCESS_MANAGER_REFRESH_MS);
    };

    const refetchNow = () => {
      if (disposed || document.hidden) return;
      window.clearTimeout(timer);
      void refresh(true).finally(() => {
        if (!disposed) schedule();
      });
    };

    refetchNow();
    window.addEventListener('focus', refetchNow);
    document.addEventListener('visibilitychange', refetchNow);
    return () => {
      disposed = true;
      window.clearTimeout(timer);
      window.removeEventListener('focus', refetchNow);
      document.removeEventListener('visibilitychange', refetchNow);
    };
  }, [isVisible, isDetached, refresh]);

  const runControl = useCallback(
    async (groupId: string, action: () => Promise<void>) => {
      if (pendingGroupId !== null || stopping) return;
      setPendingGroupId(groupId);
      setControlError(null);
      try {
        await action();
        await refresh(true);
      } catch (error) {
        if (mounted.current) setControlError(errorMessage(error));
      } finally {
        if (mounted.current) setPendingGroupId(null);
      }
    },
    [pendingGroupId, refresh, stopping],
  );

  const handleInterrupt = useCallback(
    (group: WorkloadGroup) => {
      void runControl(group.id, () => backend.processManagerInterrupt(group.id));
    },
    [backend, runControl],
  );

  const handlePauseResume = useCallback(
    (group: WorkloadGroup) => {
      void runControl(group.id, () =>
        group.paused
          ? backend.processManagerResume(group.id)
          : backend.processManagerPause(group.id),
      );
    },
    [backend, runControl],
  );

  const handleRequestStop = useCallback(
    async (group: WorkloadGroup) => {
      if (pendingGroupId !== null || stopping) return;
      setPendingGroupId(group.id);
      setControlError(null);
      try {
        const ticket = await backend.processManagerRequestStop(group.id);
        if (mounted.current) setStopConfirm(ticket);
      } catch (error) {
        if (mounted.current) {
          setControlError(errorMessage(error));
          void refresh(true);
        }
      } finally {
        if (mounted.current) setPendingGroupId(null);
      }
    },
    [backend, pendingGroupId, refresh, stopping],
  );

  const handleConfirmStop = useCallback(async () => {
    if (!stopConfirm || stopping) return;
    setStopping(true);
    setControlError(null);
    try {
      await backend.processManagerConfirmStop(stopConfirm.groupId, stopConfirm.ticket);
      if (mounted.current) setStopConfirm(null);
      await refresh(true);
    } catch (error) {
      if (mounted.current) {
        setControlError(errorMessage(error));
        setStopConfirm(null);
        void refresh(true);
      }
    } finally {
      if (mounted.current) setStopping(false);
    }
  }, [backend, refresh, stopConfirm, stopping]);

  const rows = useMemo<WorkloadRow[]>(() => {
    if (!sample || sample.protection.kind !== 'active') return [];
    return sample.groups.map(group => ({
      group,
      cpuPercent: groupCpuPercent(sample, previous, group.id),
    }));
  }, [previous, sample]);

  const visibleRows = useMemo(
    () => sortWorkloadRows(filterWorkloadRows(rows, ownerFilter), sortBy, sortDir),
    [ownerFilter, rows, sortBy, sortDir],
  );

  const activeProtection = sample?.protection.kind === 'active' ? sample.protection : null;
  const totalCpu = sample ? groupCpuPercent(sample, previous, null) : null;
  const pressureSummary = sample ? formatPressureSummary(sample.pressure, sample.admission) : null;
  const windows = sample?.total.memoryLimitHits !== undefined;
  const cgroup = sample && !windows ? formatCgroupPressure(sample.pressure) : null;
  const largest = sample && activeProtection ? formatLargestWorkload(sample) : null;
  const memoryFraction =
    activeProtection && activeProtection.limits.memoryMax > 0
      ? Math.min(1, sample!.total.memory / activeProtection.limits.memoryMax)
      : 0;
  const anyBusy = pendingGroupId !== null || stopping;

  return (
    <VStack
      as="section"
      className="process-manager-tile"
      aria-label="Process Manager"
      width="100%"
      height="100%"
      minHeight={0}
      padding={3}
      gap={3}
      isScrollable>
      <HStack gap={2} align="center" justify="between" wrap="wrap">
        <HStack gap={2} align="center" wrap="wrap">
          <Heading level={2}>Process Manager</Heading>
          {activeProtection && <Badge label={sample!.groups.length} />}
        </HStack>
        <Button
          label="Refresh"
          size="sm"
          variant="secondary"
          isLoading={refreshing}
          isDisabled={stopping}
          onClick={() => void refresh(true)}
        />
      </HStack>

      {sampleError && (
        <Banner
          status="error"
          container="section"
          role="alert"
          collapsible={false}
          title="Could not read workload usage"
          description={sampleError}
        />
      )}

      {controlError && (
        <Banner
          status="error"
          container="section"
          role="alert"
          collapsible={false}
          title="Workload control failed"
          description={controlError}
        />
      )}

      {!sample && !sampleError && (
        <Text as="p" role="status" color="secondary">
          Reading workload protection…
        </Text>
      )}

      {sample && pressureSummary && (
        <Banner
          status={
            pressureSummary.tone === 'normal'
              ? 'info'
              : pressureSummary.tone === 'warn'
                ? 'warning'
                : 'error'
          }
          container="section"
          role="status"
          collapsible={false}
          title={pressureSummary.label}
          description={formatAdmission(sample.admission)}
        />
      )}

      {sample && (
        <VStack as="section" aria-label="Memory pressure" gap={1}>
          <Text type="supporting" hasTabularNumbers>{formatPressureDetails(sample.pressure, windows)}</Text>
          {cgroup ? <>
          <Text type="supporting" hasTabularNumbers>Managed cgroup · {cgroup.memory} · {cgroup.swap}</Text>
          <Text type="supporting" hasTabularNumbers
            className={sample.pressure.oomKillCount ? 'process-manager-tone-danger' : undefined}>
            {cgroup.events}
          </Text>
          <Text type="supporting" color="secondary">
            PSI measures time stalled on memory, not memory usage. Kernel OOM counts do not include userspace kills.
          </Text>
          </> : <Text type="supporting" color="secondary">Windows reports available RAM and low-memory notifications.</Text>}
        </VStack>
      )}

      {sample?.protection.kind === 'unavailable' && (
        <Banner
          status="warning"
          container="section"
          role="status"
          collapsible={false}
          title="Protection unavailable"
          description={sample.protection.reason}
        />
      )}

      {sample && activeProtection && (
        <VStack as="section" className="process-manager-summary" aria-label="Shared local budget" gap={2}>
          <Text type="label" weight="semibold">
            Protection active · Shared local budget
          </Text>
          {largest && <Text weight="semibold" hasTabularNumbers wordBreak="break-word">{largest}</Text>}
          <Text type="supporting" hasTabularNumbers>
            {sample.groups.length} {sample.groups.length === 1 ? 'workload' : 'workloads'} · {windows ? 'Processes' : 'Tasks'}{' '}
            {sample.total.tasks} / {activeProtection.limits.tasks} · CPU {formatCpuPercent(totalCpu)} /{' '}
            {windows && !activeProtection.limits.cpuPercent ? 'cap unavailable' : `${activeProtection.limits.cpuPercent}%`} · {windows ? `Private commit ${formatBytes(sample.total.memory)} (hard limit ${formatBytes(activeProtection.limits.memoryMax)})` : <>Charged memory {formatBytes(sample.total.memory)} (soft limit{' '}
            {formatBytes(activeProtection.limits.memoryHigh)}, adaptive safety limit {formatBytes(activeProtection.limits.memoryMax)})</>}
          </Text>
          {activeProtection.limits.memoryMax > 0 && (
            <ProgressBar
              label="Shared memory budget"
              isLabelHidden
              max={100}
              value={memoryFraction * 100}
              variant={memoryFraction >= 0.9 ? 'error' : memoryFraction >= 0.7 ? 'warning' : 'neutral'}
            />
          )}
          <Text type="supporting" hasTabularNumbers color="secondary">{windows ? formatEventsSummary(sample.total) : `Task limit hits: ${sample.total.taskLimitHits}`}</Text>
          <Text type="supporting" color="secondary">
            CPU is measured between samples; 100% is one core. {' '}
            {windows ? 'Processes exclude threads. Working sets can include shared pages. Limit notifications are best effort.'
              : 'Tasks include threads. Charged memory includes cache. Anonymous resident memory is not total RSS.'}
          </Text>
        </VStack>
      )}

      {rust && <RustSharing result={rust} api={backend} refresh={refresh} />}

      {sample?.recentMemory && sample.recentMemory.length > 0 && <RecentMemory samples={sample.recentMemory} />}

      <Text type="supporting" color="secondary">
        Only managed local workloads are included. Remote processes and external daemons are not measured or controlled here.
      </Text>

      {sample && activeProtection && (
        <VStack as="section" aria-label="Managed workloads" gap={2}>
          <HStack className="process-manager-toolbar" gap={2} align="center" justify="between" wrap="wrap">
            <SegmentedControl
              label="Filter workloads"
              size="sm"
              value={ownerFilter}
              onChange={value => {
                if (value === 'all' || value === 'session' || value === 'terminal' || value === 'job') {
                  setOwnerFilter(value);
                }
              }}>
              {ownerFilterOptions.map(option => (
                <SegmentedControlItem key={option.value} value={option.value} label={option.label} />
              ))}
            </SegmentedControl>
            <HStack gap={2} align="center" wrap="wrap">
              <Selector
                label="Sort by"
                size="sm"
                value={sortBy}
                options={windows ? windowsSortOptions : sortOptions}
                onChange={value => {
                  if (
                    value === 'cpu' ||
                    value === 'memory' ||
                    value === 'tasks' ||
                    value === 'group' ||
                    value === 'label'
                  ) {
                    setSortBy(value);
                    setSortDir(defaultSortDirection(value));
                  }
                }}
              />
              <Button
                label={sortDir === 'desc' ? 'Desc' : 'Asc'}
                size="sm"
                variant="ghost"
                onClick={() => setSortDir(current => (current === 'desc' ? 'asc' : 'desc'))}
              />
            </HStack>
          </HStack>

          {visibleRows.length === 0 ? (
            <Text as="p" color="secondary">
              {sample.groups.length === 0
                ? 'No managed workloads are running.'
                : 'No managed workloads match the selected filter.'}
            </Text>
          ) : (
            <List edge="flush" hasDividers>
              {visibleRows.map(({group, cpuPercent}) => {
                const isRowPending = pendingGroupId === group.id;
                const statusText = isRowPending ? 'Applying control…' : group.stateDetail;
                const statusTone = isRowPending ? 'muted' : groupStateTone(group);
                return (
                  <ListItem
                    key={group.id}
                    label={
                      <HStack gap={2} align="center" wrap="wrap">
                        <Text weight="semibold">{group.label}</Text>
                        {group.id === sample.largestGroupId && (
                          <Text type="supporting" color="accent" weight="semibold">Largest charge</Text>
                        )}
                        <Text type="supporting" className={toneClass(statusTone)}>
                          {statusText}
                        </Text>
                      </HStack>
                    }
                    description={
                      <VStack gap={0.5}>
                        <Text type="supporting" color="secondary" hasTabularNumbers>
                          Group #{group.id} · {ownerKindLabel(group.owner)} · {group.usage.tasks}{' '}
                          {windows ? (group.usage.tasks === 1 ? 'process' : 'processes') : (group.usage.tasks === 1 ? 'task' : 'tasks')} · CPU {formatCpuPercent(cpuPercent)} · {windows ? 'Private commit' : 'Charged memory'}{' '}
                          {formatBytes(group.usage.memory)} · {windows ? 'Working set' : 'Anonymous resident'} {formatBytes(group.usage.resident)}
                        </Text>
                        <Text
                          type="supporting"
                          hasTabularNumbers
                          className={
                            group.usage.oomKills > 0 ? 'process-manager-tone-danger' : 'process-manager-tone-muted'
                          }>
                          {formatEventsSummary(group.usage)}
                        </Text>
                      </VStack>
                    }
                    endContent={
                      <HStack gap={1} align="center" wrap="wrap">
                        {group.owner.kind === 'session' && (
                          <Button
                            label="Interrupt"
                            size="sm"
                            variant="secondary"
                            isDisabled={!group.canInterrupt || anyBusy}
                            onClick={() => handleInterrupt(group)}
                          />
                        )}
                        {!windows && group.owner.kind === 'terminal' && (
                          <Button
                            label={group.paused ? 'Resume' : 'Pause'}
                            size="sm"
                            variant="secondary"
                            isDisabled={!(group.paused ? group.canResume : group.canPause) || anyBusy}
                            onClick={() => handlePauseResume(group)}
                          />
                        )}
                        <Button
                          label="Force Stop…"
                          size="sm"
                          variant="ghost"
                          isDisabled={!group.canStop || anyBusy}
                          onClick={() => void handleRequestStop(group)}
                        />
                      </HStack>
                    }
                  />
                );
              })}
            </List>
          )}
        </VStack>
      )}

      {stopConfirm && (
        <Dialog
          aria-label="Stop this workload?"
          isOpen
          purpose="required"
          width="min(90vw, 27rem)"
          onOpenChange={open => {
            if (!open && !stopping) setStopConfirm(null);
          }}>
          <VStack gap={3}>
            <DialogHeader title="Stop this workload?" />
            <Text as="p" wordBreak="break-word">
              Force stopping {stopConfirm.label} (group #{stopConfirm.groupId}) ends all processes in this group.
              Unsaved work or session state may be lost.
            </Text>
            <HStack gap={2} hAlign="end">
              <Button
                label="Cancel"
                variant="ghost"
                isDisabled={stopping}
                onClick={() => setStopConfirm(null)}
              />
              <Button
                label="Force Stop"
                variant="destructive"
                isLoading={stopping}
                onClick={() => void handleConfirmStop()}
              />
            </HStack>
          </VStack>
        </Dialog>
      )}
    </VStack>
  );
}
