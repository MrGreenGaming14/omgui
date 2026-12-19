import type {TranscriptDelta, SessionChanges} from '../../../app/shared/api';
import {hasExactKeys, parseStream} from '../../../app/shared/validation';
import {isNodeId} from '../../../app/shared/ipc';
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
