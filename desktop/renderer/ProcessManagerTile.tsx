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
import {
  PROCESS_MANAGER_REFRESH_MS,
  type ProcessManagerApi,
  type WorkloadGroup,
  type WorkloadSnapshot,
  type WorkloadStopTicket,
} from '../shared/processManager';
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

const ownerFilterOptions: {value: OwnerFilter; label: string}[] = [
  {value: 'all', label: 'All'},
  {value: 'session', label: 'Sessions'},
  {value: 'terminal', label: 'Terminals'},
  {value: 'job', label: 'Jobs'},
];

export function ProcessManagerTile({
  isVisible,
  isDetached,
  api,
}: {
  isVisible: boolean;
  isDetached: boolean;
  api?: ProcessManagerApi;
}) {
  const backend = api ?? window.omgui;
  const [sample, setSample] = useState<WorkloadSnapshot | null>(null);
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
      const next = await backend.processManagerSnapshot();
      if (!mounted.current || seq !== requestSeq.current) return;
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
  const cgroup = sample ? formatCgroupPressure(sample.pressure) : null;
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

      {sample && cgroup && (
        <VStack as="section" aria-label="Memory pressure" gap={1}>
          <Text type="supporting" hasTabularNumbers>{formatPressureDetails(sample.pressure)}</Text>
          <Text type="supporting" hasTabularNumbers>Managed cgroup · {cgroup.memory} · {cgroup.swap}</Text>
          <Text type="supporting" hasTabularNumbers
            className={sample.pressure.oomKillCount ? 'process-manager-tone-danger' : undefined}>
            {cgroup.events}
          </Text>
          <Text type="supporting" color="secondary">
            PSI measures time stalled on memory, not memory usage. Kernel OOM counts do not include userspace kills.
          </Text>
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
            {sample.groups.length} {sample.groups.length === 1 ? 'workload' : 'workloads'} · Tasks{' '}
            {sample.total.tasks} / {activeProtection.limits.tasks} · CPU {formatCpuPercent(totalCpu)} /{' '}
            {activeProtection.limits.cpuPercent}% · Charged memory {formatBytes(sample.total.memory)} (soft limit{' '}
            {formatBytes(activeProtection.limits.memoryHigh)}, hard limit {formatBytes(activeProtection.limits.memoryMax)})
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
          <Text type="supporting" hasTabularNumbers color="secondary">Task limit hits: {sample.total.taskLimitHits}</Text>
          <Text type="supporting" color="secondary">
            CPU is measured between samples; 100% is one core. Tasks include threads.
            Charged memory includes cache. Anonymous resident memory is not total RSS.
          </Text>
        </VStack>
      )}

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
                options={sortOptions}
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
                          {group.usage.tasks === 1 ? 'task' : 'tasks'} · CPU {formatCpuPercent(cpuPercent)} · Charged memory{' '}
                          {formatBytes(group.usage.memory)} · Anonymous resident {formatBytes(group.usage.resident)}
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
                        {group.owner.kind === 'terminal' && (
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
