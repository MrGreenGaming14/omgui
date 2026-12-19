import {requestsFor} from '../../../app/shared/request';
import type {SessionsApi, SessionExportFormat} from './api';
import {parseSessionId} from '../../../app/shared/sessionId';
import {parseSessionExportFormat} from './sessions';
import type {SessionRow, HarnessChoice} from '../../../app/shared/api';
import {isHarnessId} from '../../../app/shared/ipc';

const request = requestsFor<SessionsApi>({
  activation: {
    importSession: 'Importing a session requires a user gesture.',
    exportSession: 'Exporting a session requires a user gesture.',
  },
});

export const sessionsRequests = {
  importSession: request('importSession', 0, (): [] => []),
  exportSession: request('exportSession', 2, ([id, format]): [string, SessionExportFormat] => [
    parseSessionId(id),
    parseSessionExportFormat(format),
  ]),
};

export function parseSessionRows(json: string): SessionRow[] {
  const rows: unknown = JSON.parse(json);
  if (!Array.isArray(rows)) throw new TypeError('Expected a session row array');

  return rows.map((row: unknown, index) => {
    if (typeof row !== 'object' || row === null || Array.isArray(row)) {
      throw new TypeError(`Invalid session row at index ${index}`);
    }

    const { id, title, project, delegated, harness, node, waiting, working, bound, updated, seq } = row as Record<string, unknown>;
    if (
      typeof id !== 'string' ||
      typeof title !== 'string' ||
      (project !== null && typeof project !== 'string') ||
      typeof delegated !== 'boolean' ||
      (harness !== null && typeof harness !== 'string') ||
      typeof node !== 'string' ||
      typeof waiting !== 'boolean' ||
      typeof working !== 'boolean' ||
      typeof bound !== 'boolean' ||
      typeof updated !== 'number' || !Number.isInteger(updated) ||
      typeof seq !== 'number' || !Number.isInteger(seq) || seq < 0
    ) {
      throw new TypeError(`Invalid session row at index ${index}`);
    }

    return { id, title, project, delegated, harness, node, waiting, working, bound, updated };
  });
}

export function parseHarnesses(json: string): HarnessChoice[] {
  const choices: unknown = JSON.parse(json);
  if (!Array.isArray(choices) || !choices.every(row => row && isHarnessId(row.id)
    && (row.unavailableReason === null || typeof row.unavailableReason === 'string')
    && (row.deferred === undefined
      || (row.id === 'omp2' && row.deferred === true && row.unavailableReason === null)))) {
    throw new TypeError('Invalid harness list');
  }
  return choices;
}
