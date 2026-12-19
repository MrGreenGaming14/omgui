import type {SessionExportFormat, SessionImportResult} from './api';
import {parseSessionId} from '../../../app/shared/sessionId';

type SessionExportExtension = 'jsonl' | 'json' | 'xml';

export function parseSessionExportFormat(value: unknown): SessionExportFormat {
  if (value !== 'native' && value !== 'xml') {
    throw new TypeError('Invalid session export format');
  }
  return value;
}

export function parseSessionExportExtension(value: unknown): SessionExportExtension {
  if (value !== 'jsonl' && value !== 'json' && value !== 'xml') {
    throw new TypeError('Invalid session export extension');
  }
  return value;
}

export function parseSessionImportResult(value: unknown): SessionImportResult {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) {
    throw new TypeError('Invalid session import result');
  }
  const {id} = value as Record<string, unknown>;
  return {id: parseSessionId(id)};
}
