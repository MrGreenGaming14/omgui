import type {Request} from './ipc';

export const PROCESS_MANAGER_REFRESH_MS = 2_000;
const MAX_GROUP_ID = '18446744073709551615';
const MAX_GROUPS = 256;
const MAX_MEMORY_SAMPLES = 32;
const MAX_TRUSTED_WORKSPACES = 256;
const MAX_TEXT_LENGTH = 4_096;

export type WorkloadProtection =
  | {
      kind: 'active';
      limits: {
        tasks: number;
        memoryHigh: number;
        memoryMax: number;
        cpuPercent: number;
      };
    }
  | {
      kind: 'unavailable';
      reason: string;
    };

export type PressureState = 'normal' | 'watch' | 'hold';

export type PressureReason =
  | 'sustained_memory_stalls'
  | 'low_memory_headroom'
  | 'sustained_memory_pressure'
  | 'sustained_workload_reclaim'
  | 'oom_kill'
  | 'recovered'
  | 'scope_changed';

export interface WorkloadPressure {
  available: boolean;
  state: PressureState;
  enforce: boolean;
  sampleSeq: number;
  sampledAtUnixMs: number | null;
  hostHeadroomPct: number | null;
  cgroupHeadroomPct: number | null;
  psiScope: 'omgui' | 'current_cgroup' | 'host' | null;
  memorySomeAvg10Pct: number | null;
  memoryFullAvg10Pct: number | null;
  // Byte readings and events come from the managed workload cgroup, not the PSI fallback scope.
  memoryCurrentBytes: number | null;
  memoryHighBytes: number | null;
  swapCurrentBytes: number | null;
  swapMaxBytes: number | null;
  memoryHighEvents: number | null;
  memoryHighDelta: number | null;
  oomKillCount: number | null;
  lastReason: PressureReason | null;
}

export interface WorkloadUsage {
  tasks: number;
  /** Cgroup memory charge, including cache. */
  memory: number;
  /** Anonymous resident memory (memory.stat:anon), not total RSS. */
  resident: number;
  cpuUsec: number;
  taskLimitHits: number;
  memoryThrottles: number;
  oomKills: number;
}

export type WorkloadOwner =
  | {kind: 'session'; sessionId: string; title: string | null}
  | {kind: 'terminal'; terminalId: string; label: string}
  | {kind: 'job'; label: string};

export type WorkloadState = 'running' | 'working' | 'waiting' | 'idle' | 'paused' | 'exited';

export interface WorkloadGroup {
  id: string;
  owner: WorkloadOwner;
  label: string;
  state: WorkloadState;
  stateDetail: string;
  paused: boolean;
  canInterrupt: boolean;
  canPause: boolean;
  canResume: boolean;
  canStop: boolean;
  usage: WorkloadUsage;
}

interface LaunchAdmission {
  delegates: number;
  launchReviews: number;
  jamAgents: number;
  jamPrograms: number;
  recovering: boolean;
  shadowWouldDefer: number;
}

export interface WorkloadMemorySample {
  groupId: string;
  sampledAtUnixMs: number;
  /** Concurrent process RSS by class at the group's highest observed sample. */
  peakBytes: number;
  analyzerBytes: number;
  compilerBytes: number;
  agentBytes: number;
  otherBytes: number;
  exited: boolean;
}

export interface WorkloadSnapshot {
  sampledMs: number;
  sampledAtUnixMs: number;
  protection: WorkloadProtection;
  pressure: WorkloadPressure;
  admission: LaunchAdmission | null;
  largestGroupId: string | null;
  total: WorkloadUsage;
  groups: WorkloadGroup[];
  recentMemory?: WorkloadMemorySample[];
}

export interface WorkloadStopTicket {
  ticket: string;
  groupId: string;
  label: string;
}

export interface RustSharingStatus {
  state: 'off' | 'ready' | 'active' | 'unavailable';
  reason: string;
  executable: string | null;
  workspaces: string[];
  servers: number;
  consumers: number;
  /** Determined by the Electron host, not the renderer or a translated status message. */
  environmentOverride: boolean;
}

export interface ProcessManagerApi {
  processManagerSnapshot(): Promise<WorkloadSnapshot>;
  processManagerRustStatus(): Promise<RustSharingStatus>;
  processManagerRustTrust(): Promise<void>;
  processManagerRustRevoke(workspaceIndex: number): Promise<void>;
  processManagerInterrupt(groupId: string): Promise<void>;
  processManagerPause(groupId: string): Promise<void>;
  processManagerResume(groupId: string): Promise<void>;
  processManagerRequestStop(groupId: string): Promise<WorkloadStopTicket>;
  processManagerConfirmStop(groupId: string, ticket: string): Promise<void>;
}

function request<Args extends unknown[]>(
  method: keyof ProcessManagerApi,
  arity: number,
  parse: (args: readonly unknown[]) => Args,
): Request<Args> {
  return {
    channel: `omgui:${method}`,
    parse(args) {
      if (args.length !== arity) throw new TypeError(`${method} expects ${arity} arguments`);
      return parse(args);
    },
  };
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) return false;
  const proto: unknown = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function isNonNegativeInt(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value) && Number.isInteger(value) && value >= 0;
}

function isOptionalPercent(value: unknown): value is number | null {
  return value === null || (typeof value === 'number' && Number.isFinite(value) && value >= 0 && value <= 100);
}

function parseBoundedText(value: unknown, label: string): string {
  if (typeof value !== 'string' || value.length > MAX_TEXT_LENGTH || /[\uD800-\uDFFF]/u.test(value)) {
    throw new TypeError(`Invalid ${label}`);
  }
  return value;
}

export function parseWorkloadGroupId(value: unknown): string {
  if (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= MAX_GROUP_ID.length &&
    !/[^0-9]/.test(value) &&
    value[0] !== '0' &&
    (value.length < MAX_GROUP_ID.length || value <= MAX_GROUP_ID)
  ) {
    return value;
  }
  throw new TypeError('Invalid workload group ID');
}

export function parseStopTicket(value: unknown): string {
  if (typeof value !== 'string' || !/^[0-9a-f]{32}$/.test(value)) {
    throw new TypeError('Invalid workload stop confirmation');
  }
  return value;
}

export const processManagerRequests = {
  processManagerSnapshot: request('processManagerSnapshot', 0, (): [] => []),
  processManagerRustStatus: request('processManagerRustStatus', 0, (): [] => []),
  processManagerRustTrust: request('processManagerRustTrust', 0, (): [] => []),
  processManagerRustRevoke: request('processManagerRustRevoke', 1, ([index]): [number] => {
    if (!isNonNegativeInt(index) || index >= MAX_TRUSTED_WORKSPACES) throw new TypeError('Invalid trusted workspace index');
    return [index];
  }),
  processManagerInterrupt: request('processManagerInterrupt', 1, ([groupId]): [string] => [
    parseWorkloadGroupId(groupId),
  ]),
  processManagerPause: request('processManagerPause', 1, ([groupId]): [string] => [
    parseWorkloadGroupId(groupId),
  ]),
  processManagerResume: request('processManagerResume', 1, ([groupId]): [string] => [
    parseWorkloadGroupId(groupId),
  ]),
  processManagerRequestStop: request('processManagerRequestStop', 1, ([groupId]): [string] => [
    parseWorkloadGroupId(groupId),
  ]),
  processManagerConfirmStop: request('processManagerConfirmStop', 2, ([groupId, ticket]): [string, string] => [
    parseWorkloadGroupId(groupId),
    parseStopTicket(ticket),
  ]),
};

export function parseRustSharingStatus(json: string, environmentOverride: boolean): RustSharingStatus {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed)) throw new TypeError('Invalid Rust sharing status');
  const {state, reason, executable, workspaces, servers, consumers} = parsed;
  if (
    (state !== 'off' && state !== 'ready' && state !== 'active' && state !== 'unavailable') ||
    !Array.isArray(workspaces) || workspaces.length > MAX_TRUSTED_WORKSPACES ||
    !isNonNegativeInt(servers) || !isNonNegativeInt(consumers)
  ) {
    throw new TypeError('Invalid Rust sharing status');
  }
  return {
    state,
    reason: parseBoundedText(reason, 'Rust sharing reason'),
    executable: executable === null ? null : parseBoundedText(executable, 'Rust analyzer path'),
    workspaces: workspaces.map(path => parseBoundedText(path, 'trusted workspace')),
    servers,
    consumers,
    environmentOverride,
  };
}

function parseUsage(value: unknown, label: string): WorkloadUsage {
  if (!isPlainRecord(value)) throw new TypeError(`Invalid ${label}`);
  const {tasks, memory, resident, cpuUsec, taskLimitHits, memoryThrottles, oomKills} = value;
  if (
    !isNonNegativeInt(tasks) ||
    !isNonNegativeInt(memory) ||
    !isNonNegativeInt(resident) ||
    !isNonNegativeInt(cpuUsec) ||
    !isNonNegativeInt(taskLimitHits) ||
    !isNonNegativeInt(memoryThrottles) ||
    !isNonNegativeInt(oomKills)
  ) {
    throw new TypeError(`Invalid ${label}`);
  }
  return {tasks, memory, resident, cpuUsec, taskLimitHits, memoryThrottles, oomKills};
}

function parseProtection(value: unknown): WorkloadProtection {
  if (!isPlainRecord(value)) throw new TypeError('Invalid workload protection');
  if (value.kind === 'active') {
    if (!isPlainRecord(value.limits)) throw new TypeError('Invalid workload limits');
    const {tasks, memoryHigh, memoryMax, cpuPercent} = value.limits;
    if (
      !isNonNegativeInt(tasks) ||
      !isNonNegativeInt(memoryHigh) ||
      !isNonNegativeInt(memoryMax) ||
      !isNonNegativeInt(cpuPercent)
    ) {
      throw new TypeError('Invalid workload limits');
    }
    return {kind: 'active', limits: {tasks, memoryHigh, memoryMax, cpuPercent}};
  }
  if (value.kind === 'unavailable') {
    return {kind: 'unavailable', reason: parseBoundedText(value.reason, 'protection unavailable reason')};
  }
  throw new TypeError('Invalid workload protection kind');
}

function isPressureState(value: unknown): value is PressureState {
  return value === 'normal' || value === 'watch' || value === 'hold';
}

function isPressureReason(value: unknown): value is PressureReason {
  return (
    value === 'sustained_memory_stalls' ||
    value === 'low_memory_headroom' ||
    value === 'sustained_memory_pressure' ||
    value === 'sustained_workload_reclaim' ||
    value === 'oom_kill' ||
    value === 'recovered' ||
    value === 'scope_changed'
  );
}

function parseReading(value: unknown): number | null {
  if (value === null || isNonNegativeInt(value)) return value;
  throw new TypeError('Invalid workload pressure reading');
}

function parsePressure(value: unknown): WorkloadPressure {
  if (!isPlainRecord(value)) throw new TypeError('Invalid workload pressure');
  const {
    available,
    state,
    enforce,
    sampleSeq,
    sampledAtUnixMs,
    hostHeadroomPct,
    cgroupHeadroomPct,
    psiScope,
    memorySomeAvg10Pct,
    memoryFullAvg10Pct,
    lastReason,
  } = value;
  if (
    typeof available !== 'boolean' ||
    !isPressureState(state) ||
    typeof enforce !== 'boolean' ||
    !isNonNegativeInt(sampleSeq) ||
    (sampledAtUnixMs !== null && !isNonNegativeInt(sampledAtUnixMs)) ||
    !isOptionalPercent(hostHeadroomPct) ||
    !isOptionalPercent(cgroupHeadroomPct) ||
    (psiScope !== null && psiScope !== 'omgui' && psiScope !== 'current_cgroup' && psiScope !== 'host') ||
    !isOptionalPercent(memorySomeAvg10Pct) ||
    !isOptionalPercent(memoryFullAvg10Pct) ||
    (lastReason !== null && !isPressureReason(lastReason))
  ) {
    throw new TypeError('Invalid workload pressure');
  }
  return {
    available,
    state,
    enforce,
    sampleSeq,
    sampledAtUnixMs,
    hostHeadroomPct,
    cgroupHeadroomPct,
    psiScope,
    memorySomeAvg10Pct,
    memoryFullAvg10Pct,
    memoryCurrentBytes: parseReading(value.memoryCurrentBytes),
    memoryHighBytes: parseReading(value.memoryHighBytes),
    swapCurrentBytes: parseReading(value.swapCurrentBytes),
    swapMaxBytes: parseReading(value.swapMaxBytes),
    memoryHighEvents: parseReading(value.memoryHighEvents),
    memoryHighDelta: parseReading(value.memoryHighDelta),
    oomKillCount: parseReading(value.oomKillCount),
    lastReason,
  };
}

function parseOwner(value: unknown): WorkloadOwner {
  if (!isPlainRecord(value)) throw new TypeError('Invalid workload owner');
  switch (value.kind) {
    case 'session': {
      const sessionId = parseBoundedText(value.sessionId, 'workload session ID');
      if (!sessionId) throw new TypeError('Invalid workload session ID');
      const title = value.title === null ? null : parseBoundedText(value.title, 'workload session title');
      return {kind: 'session', sessionId, title};
    }
    case 'terminal': {
      const terminalId = parseWorkloadGroupId(value.terminalId);
      const label = parseBoundedText(value.label, 'workload terminal label');
      return {kind: 'terminal', terminalId, label};
    }
    case 'job':
      return {kind: 'job', label: parseBoundedText(value.label, 'workload job label')};
    default:
      throw new TypeError('Invalid workload owner kind');
  }
}

function isWorkloadState(value: unknown): value is WorkloadState {
  return (
    value === 'running' ||
    value === 'working' ||
    value === 'waiting' ||
    value === 'idle' ||
    value === 'paused' ||
    value === 'exited'
  );
}

function parseGroup(value: unknown, index: number): WorkloadGroup {
  if (!isPlainRecord(value)) throw new TypeError(`Invalid workload group at index ${index}`);
  const {
    id,
    owner,
    label,
    state,
    stateDetail,
    paused,
    canInterrupt,
    canPause,
    canResume,
    canStop,
    usage,
  } = value;
  if (
    !isWorkloadState(state) ||
    typeof paused !== 'boolean' ||
    typeof canInterrupt !== 'boolean' ||
    typeof canPause !== 'boolean' ||
    typeof canResume !== 'boolean' ||
    typeof canStop !== 'boolean'
  ) {
    throw new TypeError(`Invalid workload group at index ${index}`);
  }
  return {
    id: parseWorkloadGroupId(id),
    owner: parseOwner(owner),
    label: parseBoundedText(label, 'workload group label'),
    state,
    stateDetail: parseBoundedText(stateDetail, 'workload group state detail'),
    paused,
    canInterrupt,
    canPause,
    canResume,
    canStop,
    usage: parseUsage(usage, `workload group usage at index ${index}`),
  };
}

function parseAdmission(value: unknown): LaunchAdmission | null {
  if (value === null) return null;
  if (!isPlainRecord(value)) throw new TypeError('Invalid launch admission');
  const {delegates, launchReviews, jamAgents, jamPrograms, recovering, shadowWouldDefer} = value;
  if (
    !isNonNegativeInt(delegates) ||
    !isNonNegativeInt(launchReviews) ||
    !isNonNegativeInt(jamAgents) ||
    !isNonNegativeInt(jamPrograms) ||
    typeof recovering !== 'boolean' ||
    !isNonNegativeInt(shadowWouldDefer)
  ) {
    throw new TypeError('Invalid launch admission');
  }
  return {delegates, launchReviews, jamAgents, jamPrograms, recovering, shadowWouldDefer};
}

function parseMemorySample(value: unknown): WorkloadMemorySample {
  if (!isPlainRecord(value)) throw new TypeError('Invalid workload memory sample');
  const {sampledAtUnixMs, peakBytes, analyzerBytes, compilerBytes, agentBytes, otherBytes, exited} = value;
  if (
    !isNonNegativeInt(sampledAtUnixMs) || sampledAtUnixMs > 8_640_000_000_000_000 ||
    !isNonNegativeInt(peakBytes) || !Number.isSafeInteger(peakBytes) ||
    !isNonNegativeInt(analyzerBytes) || !isNonNegativeInt(compilerBytes) ||
    !isNonNegativeInt(agentBytes) || !isNonNegativeInt(otherBytes) ||
    peakBytes !== analyzerBytes + compilerBytes + agentBytes + otherBytes ||
    typeof exited !== 'boolean'
  ) {
    throw new TypeError('Invalid workload memory sample');
  }
  return {
    groupId: parseWorkloadGroupId(value.groupId),
    sampledAtUnixMs, peakBytes, analyzerBytes, compilerBytes, agentBytes, otherBytes, exited,
  };
}

export function parseWorkloadSnapshot(json: string): WorkloadSnapshot {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed)) throw new TypeError('Invalid workload snapshot');
  const {sampledMs, sampledAtUnixMs, protection, pressure, total, groups, recentMemory} = parsed;
  if (
    !isNonNegativeInt(sampledMs) ||
    !isNonNegativeInt(sampledAtUnixMs) ||
    !Array.isArray(groups) ||
    groups.length > MAX_GROUPS ||
    (recentMemory !== undefined && (!Array.isArray(recentMemory) || recentMemory.length > MAX_MEMORY_SAMPLES))
  ) {
    throw new TypeError('Invalid workload snapshot');
  }
  const parsedGroups = groups.map(parseGroup);
  const largestGroupId = parsed.largestGroupId === null ? null : parseWorkloadGroupId(parsed.largestGroupId);
  if (largestGroupId !== null && !parsedGroups.some(group => group.id === largestGroupId && group.usage.tasks > 0)) {
    throw new TypeError('Invalid largest active workload');
  }
  return {
    sampledMs,
    sampledAtUnixMs,
    protection: parseProtection(protection),
    pressure: parsePressure(pressure),
    admission: parseAdmission(parsed.admission),
    largestGroupId,
    total: parseUsage(total, 'workload total usage'),
    groups: parsedGroups,
    ...(recentMemory !== undefined && {recentMemory: recentMemory.map(parseMemorySample)}),
  };
}

export function parseWorkloadStopTicket(json: string): WorkloadStopTicket {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed)) throw new TypeError('Invalid workload stop ticket');
  return {
    ticket: parseStopTicket(parsed.ticket),
    groupId: parseWorkloadGroupId(parsed.groupId),
    label: parseBoundedText(parsed.label, 'workload stop label'),
  };
}
