import type {HarnessChoice, SessionChanges, SessionRow, TranscriptDelta} from '../../../app/shared/api';
import {isHarnessId, isNodeId} from '../../../app/shared/ipc';
import {hasExactKeys, parseStream} from '../../../app/shared/validation';
import {parseSessionId} from '../../../app/shared/sessionId';

function parseDelta(value: unknown): TranscriptDelta {
  if (!hasExactKeys(value, ['session', 'stream', 'from', 'to', 'id', 'role', 'text'])) {
    throw new TypeError('Invalid transcript delta');
  }
  const {session, stream, from, to, id, role, text} = value;
  if (typeof from !== 'number' || !Number.isSafeInteger(from) || from < 0 ||
      typeof to !== 'number' || !Number.isSafeInteger(to) || to <= from || !isNodeId(id) ||
      (role !== 'assistant' && role !== 'reasoning') || typeof text !== 'string') {
    throw new TypeError('Invalid transcript delta');
  }
  return {session: parseSessionId(session), stream: parseStream(stream), from, to, id, role, text};
}

export function parseSessionChanges(value: unknown): SessionChanges {
  const keys = ['cursor', 'resync', 'changed', 'removed'];
  if (!hasExactKeys(value, keys) && !hasExactKeys(value, [...keys, 'deltas'])) {
    throw new TypeError('Invalid session changes');
  }
  const {cursor, resync, changed, removed, deltas} = value;
  if (typeof cursor !== 'string' || !cursor || cursor.length > 128 || typeof resync !== 'boolean' ||
      !Array.isArray(changed) || !Array.isArray(removed)) {
    throw new TypeError('Invalid session changes');
  }
  const batch: SessionChanges = {cursor, resync, changed: changed.map(parseSessionId), removed: removed.map(parseSessionId)};
  if (deltas !== undefined) {
    if (resync || !Array.isArray(deltas)) throw new TypeError('Invalid session changes');
    batch.deltas = deltas.map(parseDelta);
    if (batch.deltas.some(delta => !batch.changed.includes(delta.session) || batch.removed.includes(delta.session))) {
      throw new TypeError('Invalid transcript delta session');
    }
  }
  return batch;
}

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
