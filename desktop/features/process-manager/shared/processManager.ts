import {
  type RustSharingStatus, rustSharingFields, type WorkloadMemorySample, memorySampleFields, type WorkloadSnapshot,
  snapshotFields, type WorkloadStopTicket, ticketFields,
} from './api';
import {project} from '../../../app/shared/validation';

export const PROCESS_MANAGER_REFRESH_MS = 2_000;
const MAX_MEMORY_SAMPLES = 32;

export function parseRustSharingStatus(json: string, environmentOverride: boolean): RustSharingStatus {
  return Object.assign(project(rustSharingFields, JSON.parse(json), 'Rust sharing status'), {environmentOverride});
}

function parseMemorySample(value: unknown): WorkloadMemorySample {
  const sample = project(memorySampleFields, value, 'workload memory sample');
  const {peakBytes, analyzerBytes, compilerBytes, agentBytes, otherBytes} = sample;
  if (peakBytes !== analyzerBytes + compilerBytes + agentBytes + otherBytes) {
    throw new TypeError('Invalid workload memory sample');
  }
  return sample;
}

export function parseWorkloadSnapshot(json: string): WorkloadSnapshot {
  const parsed = JSON.parse(json);
  const snapshot: WorkloadSnapshot = project(snapshotFields, parsed, 'workload snapshot');
  const recentMemory: unknown = parsed.recentMemory;
  if (recentMemory !== undefined) {
    if (!Array.isArray(recentMemory) || recentMemory.length > MAX_MEMORY_SAMPLES) {
      throw new TypeError('Invalid workload snapshot');
    }
    snapshot.recentMemory = recentMemory.map(parseMemorySample);
  }
  const {largestGroupId, groups} = snapshot;
  if (largestGroupId !== null && !groups.some(group => group.id === largestGroupId && group.usage.tasks > 0)) {
    throw new TypeError('Invalid largest active workload');
  }
  return snapshot;
}

export function parseWorkloadStopTicket(json: string): WorkloadStopTicket {
  return project(ticketFields, JSON.parse(json), 'workload stop ticket');
}
