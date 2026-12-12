import {requestsFor} from './request';
import {type Decoded, flag, hexToken, int, oneOf, plainRecord, project} from './validation';

export const PROCESS_MANAGER_REFRESH_MS = 2_000;
const MAX_GROUP_ID = '18446744073709551615';
const MAX_GROUPS = 256;
const MAX_TEXT_LENGTH = 4_096;

export type WorkloadOwner =
  | {kind: 'session'; sessionId: string; title: string | null}
  | {kind: 'terminal'; terminalId: string; label: string}
  | {kind: 'job'; label: string};

export type WorkloadUsage = Decoded<typeof usageFields>;
export type WorkloadPressure = Decoded<typeof pressureFields>;
export type WorkloadGroup = Decoded<typeof groupFields>;
export type WorkloadSnapshot = Decoded<typeof snapshotFields>;
export type WorkloadStopTicket = Decoded<typeof ticketFields>;

export interface ProcessManagerApi {
  processManagerSnapshot(): Promise<WorkloadSnapshot>;
  processManagerInterrupt(groupId: string): Promise<void>;
  processManagerPause(groupId: string): Promise<void>;
  processManagerResume(groupId: string): Promise<void>;
  processManagerRequestStop(groupId: string): Promise<WorkloadStopTicket>;
  processManagerConfirmStop(groupId: string, ticket: string): Promise<void>;
}

const request = requestsFor<ProcessManagerApi>();

function counter(value: unknown, label: string) {
  return int(value, 0, Infinity, label);
}

function optionalPercent(value: unknown) {
  if (value === null || (typeof value === 'number' && value >= 0 && value <= 100)) return value;
  throw new TypeError('Invalid workload pressure');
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
  return hexToken(value, 'workload stop confirmation');
}

export const processManagerRequests = {
  processManagerSnapshot: request('processManagerSnapshot', 0, (): [] => []),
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

const usageFields = {
  tasks: counter,
  memory: counter,
  resident: counter,
  cpuUsec: counter,
  taskLimitHits: counter,
  memoryThrottles: counter,
  oomKills: counter,
};

const limitFields = {
  tasks: counter,
  memoryHigh: counter,
  memoryMax: counter,
  cpuPercent: counter,
};

type WorkloadProtection =
  | {kind: 'active'; limits: Decoded<typeof limitFields>}
  | {kind: 'unavailable'; reason: string};

function parseProtection(value: unknown): WorkloadProtection {
  const protection = plainRecord(value, 'workload protection');
  if (protection.kind === 'active') {
    return {kind: 'active', limits: project(limitFields, protection.limits, 'workload limits')};
  }
  if (protection.kind === 'unavailable') {
    return {
      kind: 'unavailable',
      reason: parseBoundedText(protection.reason, 'protection unavailable reason'),
    };
  }
  throw new TypeError('Invalid workload protection kind');
}

const pressureFields = {
  available: flag,
  state: oneOf('normal', 'watch', 'hold'),
  enforce: flag,
  sampleSeq: counter,
  sampledAtUnixMs: (value: unknown, label: string) => value === null ? null : counter(value, label),
  hostHeadroomPct: optionalPercent,
  cgroupHeadroomPct: optionalPercent,
  memorySomeAvg10Pct: optionalPercent,
  memoryFullAvg10Pct: optionalPercent,
  lastReason: (value: unknown, label: string) => value === null ? null : pressureReason(value, label),
};

const pressureReason = oneOf(
  'sustained_memory_stalls',
  'low_memory_headroom',
  'sustained_memory_pressure',
  'oom_kill',
  'recovered',
  'scope_changed',
);

function parseOwner(value: unknown): WorkloadOwner {
  const owner = plainRecord(value, 'workload owner');
  switch (owner.kind) {
    case 'session': {
      const sessionId = parseBoundedText(owner.sessionId, 'workload session ID');
      if (!sessionId) throw new TypeError('Invalid workload session ID');
      const title = owner.title === null ? null : parseBoundedText(owner.title, 'workload session title');
      return {kind: 'session', sessionId, title};
    }
    case 'terminal':
      return {
        kind: 'terminal',
        terminalId: parseWorkloadGroupId(owner.terminalId),
        label: parseBoundedText(owner.label, 'workload terminal label'),
      };
    case 'job':
      return {kind: 'job', label: parseBoundedText(owner.label, 'workload job label')};
    default:
      throw new TypeError('Invalid workload owner kind');
  }
}

const groupFields = {
  id: parseWorkloadGroupId,
  owner: parseOwner,
  label: (value: unknown) => parseBoundedText(value, 'workload group label'),
  state: oneOf('running', 'working', 'waiting', 'idle', 'paused', 'exited'),
  stateDetail: (value: unknown) => parseBoundedText(value, 'workload group state detail'),
  paused: flag,
  canInterrupt: flag,
  canPause: flag,
  canResume: flag,
  canStop: flag,
  usage: (value: unknown, label: string) => project(usageFields, value, label),
};

const snapshotFields = {
  sampledMs: counter,
  sampledAtUnixMs: counter,
  protection: parseProtection,
  pressure: (value: unknown) => project(pressureFields, value, 'workload pressure'),
  total: (value: unknown) => project(usageFields, value, 'workload total usage'),
  groups(value: unknown) {
    if (!Array.isArray(value) || value.length > MAX_GROUPS) throw new TypeError('Invalid workload snapshot');
    return value.map((group, index) => project(groupFields, group, `workload group at index ${index}`));
  },
};

const ticketFields = {
  ticket: parseStopTicket,
  groupId: parseWorkloadGroupId,
  label: (value: unknown) => parseBoundedText(value, 'workload stop label'),
};

export function parseWorkloadSnapshot(json: string): WorkloadSnapshot {
  return project(snapshotFields, JSON.parse(json), 'workload snapshot');
}

export function parseWorkloadStopTicket(json: string): WorkloadStopTicket {
  return project(ticketFields, JSON.parse(json), 'workload stop ticket');
}
