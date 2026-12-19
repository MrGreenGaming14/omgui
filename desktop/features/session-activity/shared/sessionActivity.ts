import {int, isPlainRecord, isInt, nullableString} from '../../../app/shared/validation';
import type {
  AgentPresence, ActivityTone, AgentSummary, AgentDetailsView, AgentItem, BackgroundJobItem,
  SessionActivitySnapshot, AgentTranscriptPayload, SessionTreeRowKind, SessionTreeSnapshot, RewindResult, BtwTurn,
  BtwRecord, BtwSnapshot, HarnessAvailabilityStatus, HarnessesOverview,
} from './api';
import {parseSessionId} from '../../../app/shared/sessionId';
import {parseFullOutputRef, parseTranscript, parseTranscriptMessages} from '../../transcript/shared/api';
import type {Transcript} from '../../transcript/shared/api';

export const SESSION_ACTIVITY_MAX_QUESTION_LENGTH = 65_536;

export function parseNodeId(value: unknown): number {
  return int(value, 1, Number.MAX_SAFE_INTEGER, 'node ID');
}

export function parseHarnessId(value: unknown): string {
  if (typeof value !== 'string' || value.length === 0 || value.length > 64 || /[^A-Za-z0-9_-]/.test(value)) {
    throw new TypeError('Invalid harness ID');
  }
  return value;
}

function optionalString(value: unknown): value is string | undefined {
  return value === undefined || typeof value === 'string';
}

function optionalInt(value: unknown): value is number | undefined {
  return value === undefined || (typeof value === 'number' && Number.isSafeInteger(value));
}

function optionalNumber(value: unknown): value is number | undefined {
  return value === undefined || (typeof value === 'number' && Number.isFinite(value));
}

function isAgentPresence(value: unknown): value is AgentPresence {
  return value === 'live' || value === 'idle' || value === 'asleep';
}

function isActivityTone(value: unknown): value is ActivityTone {
  return value === 'accent' || value === 'ok' || value === 'warn' || value === 'danger' || value === 'muted';
}

function parseAgentSummary(value: unknown): AgentSummary | undefined {
  if (value === undefined) return undefined;
  if (!isPlainRecord(value) ||
      !optionalString(value.model) || !optionalString(value.modelShort) ||
      !optionalInt(value.totalTokens) || !optionalInt(value.contextTokens) ||
      !optionalInt(value.contextWindow) || !optionalInt(value.contextPercent) ||
      !optionalNumber(value.cost) || !optionalString(value.costLabel) ||
      !optionalString(value.activity)) {
    throw new TypeError('Invalid agent summary');
  }
  return value as AgentSummary;
}

function parseAgentDetails(value: unknown): AgentDetailsView | undefined {
  if (value === undefined) return undefined;
  if (!isPlainRecord(value) || !Array.isArray(value.sections)) {
    throw new TypeError('Invalid agent details');
  }
  const sections = value.sections.map((section, sectionIndex) => {
    if (!isPlainRecord(section) || typeof section.title !== 'string' || !Array.isArray(section.fields)) {
      throw new TypeError(`Invalid agent detail section at index ${sectionIndex}`);
    }
    const fields = section.fields.map((field, fieldIndex) => {
      if (!isPlainRecord(field) || typeof field.label !== 'string' || typeof field.value !== 'string' ||
          !optionalInt(field.timestampMs)) {
        throw new TypeError(`Invalid agent detail field at index ${fieldIndex}`);
      }
      return {
        label: field.label,
        value: field.value,
        ...(field.timestampMs === undefined ? {} : {timestampMs: field.timestampMs}),
      };
    });
    return {title: section.title, fields};
  });
  return {sections};
}

function parseAgentItem(value: unknown, index: number): AgentItem {
  if (!isPlainRecord(value) || !isAgentPresence(value.presence) || !isActivityTone(value.tone) ||
      typeof value.title !== 'string' || !optionalString(value.fullTitle) ||
      !optionalString(value.id) || !optionalString(value.childSessionId) || !optionalString(value.harness) ||
      typeof value.statusLabel !== 'string' || typeof value.running !== 'boolean' ||
      typeof value.pending !== 'boolean' || typeof value.waitingForInput !== 'boolean' ||
      typeof value.waitingOn !== 'boolean' || !optionalString(value.delegatedAccess) ||
      typeof value.detached !== 'boolean' || !optionalInt(value.exitCode) ||
      !optionalInt(value.elapsedMs) || typeof value.output !== 'string' ||
      !optionalString(value.outputPreview) || typeof value.canOpen !== 'boolean' ||
      typeof value.canOpenSession !== 'boolean' || typeof value.hasTranscript !== 'boolean' ||
      typeof value.canDetach !== 'boolean' || typeof value.canStop !== 'boolean') {
    throw new TypeError(`Invalid agent item at index ${index}`);
  }
  return {
    nodeId: parseNodeId(value.nodeId),
    ...(value.id === undefined ? {} : {id: value.id}),
    ...(value.childSessionId === undefined ? {} : {childSessionId: parseSessionId(value.childSessionId)}),
    ...(value.harness === undefined ? {} : {harness: value.harness}),
    presence: value.presence,
    title: value.title,
    ...(value.fullTitle === undefined ? {} : {fullTitle: value.fullTitle}),
    statusLabel: value.statusLabel,
    tone: value.tone,
    running: value.running,
    pending: value.pending,
    waitingForInput: value.waitingForInput,
    waitingOn: value.waitingOn,
    ...(value.delegatedAccess === undefined ? {} : {delegatedAccess: value.delegatedAccess}),
    detached: value.detached,
    ...(value.exitCode === undefined ? {} : {exitCode: value.exitCode}),
    ...(value.elapsedMs === undefined ? {} : {elapsedMs: value.elapsedMs}),
    output: value.output,
    ...(value.outputPreview === undefined ? {} : {outputPreview: value.outputPreview}),
    canOpen: value.canOpen,
    canOpenSession: value.canOpenSession,
    hasTranscript: value.hasTranscript,
    canDetach: value.canDetach,
    canStop: value.canStop,
    ...(value.summary === undefined ? {} : {summary: parseAgentSummary(value.summary)}),
    ...(value.details === undefined ? {} : {details: parseAgentDetails(value.details)}),
  };
}

function parseBackgroundJobItem(value: unknown, index: number): BackgroundJobItem {
  if (!isPlainRecord(value) || !isActivityTone(value.tone) ||
      typeof value.title !== 'string' || !optionalString(value.fullTitle) ||
      typeof value.statusLabel !== 'string' || typeof value.running !== 'boolean' ||
      !optionalInt(value.exitCode) || !optionalInt(value.elapsedMs) ||
      typeof value.detached !== 'boolean' || typeof value.waitingOn !== 'boolean' ||
      typeof value.canStop !== 'boolean' || typeof value.output !== 'string' ||
      !optionalString(value.outputPreview)) {
    throw new TypeError(`Invalid background job item at index ${index}`);
  }
  return {
    nodeId: parseNodeId(value.nodeId),
    title: value.title,
    ...(value.fullTitle === undefined ? {} : {fullTitle: value.fullTitle}),
    statusLabel: value.statusLabel,
    tone: value.tone,
    running: value.running,
    ...(value.exitCode === undefined ? {} : {exitCode: value.exitCode}),
    ...(value.elapsedMs === undefined ? {} : {elapsedMs: value.elapsedMs}),
    detached: value.detached,
    waitingOn: value.waitingOn,
    canStop: value.canStop,
    output: value.output,
    ...(value.outputPreview === undefined ? {} : {outputPreview: value.outputPreview}),
    ...(value.fullOutput === undefined ? {} : {fullOutput: parseFullOutputRef(value.fullOutput)}),
  };
}

export function parseSessionActivitySnapshot(json: string): SessionActivitySnapshot {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed) || typeof parsed.waitBlocked !== 'boolean' ||
      typeof parsed.nowMs !== 'number' || !Number.isSafeInteger(parsed.nowMs) ||
      !Array.isArray(parsed.agents) || !Array.isArray(parsed.jobs)) {
    throw new TypeError('Invalid session activity snapshot');
  }
  return {
    sessionId: parseSessionId(parsed.sessionId),
    waitBlocked: parsed.waitBlocked,
    nowMs: parsed.nowMs,
    agents: parsed.agents.map(parseAgentItem),
    jobs: parsed.jobs.map(parseBackgroundJobItem),
  };
}

export function parseAgentTranscriptPayload(json: string): AgentTranscriptPayload {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed) || typeof parsed.title !== 'string' || !isPlainRecord(parsed.transcript)) {
    throw new TypeError('Invalid subagent transcript payload');
  }
  return {
    title: parsed.title,
    transcript: parseTranscript(JSON.stringify(parsed.transcript)),
  };
}

export function parseAgentTranscriptPreview(json: string): Transcript['messages'] {
  return parseTranscriptMessages(JSON.parse(json));
}

function isTreeRowKind(value: unknown): value is SessionTreeRowKind {
  return value === 'session' || value === 'forkPoint' || value === 'turn';
}

export function parseSessionTreeSnapshot(json: string): SessionTreeSnapshot {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed) || !Array.isArray(parsed.rows)) {
    throw new TypeError('Invalid session tree snapshot');
  }
  return {
    currentId: parseSessionId(parsed.currentId),
    rows: parsed.rows.map((row, index) => {
      if (!isPlainRecord(row) || typeof row.rowId !== 'string' || !isTreeRowKind(row.kind) ||
          !isInt(row.depth) ||
          typeof row.label !== 'string' || !optionalString(row.harness) ||
          typeof row.delegated !== 'boolean' || typeof row.isCurrent !== 'boolean' ||
          typeof row.onPath !== 'boolean' || typeof row.hasChildren !== 'boolean' ||
          (row.turnNodeId !== undefined && !isInt(row.turnNodeId, 1, Number.MAX_SAFE_INTEGER)) ||
          (row.seq !== undefined && !isInt(row.seq, 0, Number.MAX_SAFE_INTEGER))) {
        throw new TypeError(`Invalid session tree row at index ${index}`);
      }
      return {
        rowId: row.rowId,
        kind: row.kind,
        depth: row.depth,
        sessionId: parseSessionId(row.sessionId),
        label: row.label,
        ...(row.harness === undefined ? {} : {harness: row.harness}),
        delegated: row.delegated,
        isCurrent: row.isCurrent,
        onPath: row.onPath,
        hasChildren: row.hasChildren,
        ...(row.turnNodeId === undefined ? {} : {turnNodeId: row.turnNodeId}),
        ...(row.seq === undefined ? {} : {seq: row.seq}),
      };
    }),
  };
}

export function parseRewindResult(json: string): RewindResult {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed) || (parsed.status !== 'ok' && parsed.status !== 'recovery') ||
      !nullableString(parsed.draft) || !nullableString(parsed.message)) {
    throw new TypeError('Invalid rewind result');
  }
  return {status: parsed.status, draft: parsed.draft, message: parsed.message};
}

function parseBtwTurn(value: unknown, index: number): BtwTurn {
  if (!isPlainRecord(value) || typeof value.question !== 'string' || typeof value.answer !== 'string' ||
      typeof value.status !== 'string' || !nullableString(value.error)) {
    throw new TypeError(`Invalid side question follow-up at index ${index}`);
  }
  return {question: value.question, answer: value.answer, status: value.status, error: value.error};
}

function parseBtwRecordValue(value: unknown): BtwRecord {
  if (!isPlainRecord(value) || typeof value.id !== 'string' || !value.id ||
      typeof value.question !== 'string' || typeof value.answer !== 'string' ||
      typeof value.status !== 'string' || !nullableString(value.error) ||
      !Array.isArray(value.followUps) || typeof value.updatedAt !== 'number' || !Number.isFinite(value.updatedAt)) {
    throw new TypeError('Invalid side question record');
  }
  return {
    id: value.id,
    question: value.question,
    answer: value.answer,
    status: value.status,
    error: value.error,
    followUps: value.followUps.map(parseBtwTurn),
    updatedAt: value.updatedAt,
  };
}

export function parseBtwRecord(json: string): BtwRecord {
  return parseBtwRecordValue(JSON.parse(json));
}

export function parseBtwSnapshot(json: string): BtwSnapshot {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed) || typeof parsed.available !== 'boolean' || typeof parsed.bound !== 'boolean' ||
      typeof parsed.running !== 'boolean' || !nullableString(parsed.reason) || !Array.isArray(parsed.records)) {
    throw new TypeError('Invalid side questions snapshot');
  }
  return {
    available: parsed.available,
    bound: parsed.bound,
    running: parsed.running,
    reason: parsed.reason,
    records: parsed.records.map(parseBtwRecordValue),
  };
}

function isHarnessAvailabilityStatus(value: unknown): value is HarnessAvailabilityStatus {
  return value === 'ready' || value === 'notInstalled' || value === 'unreachable' ||
    value === 'incompatible' || value === 'failed' || value === 'unknown';
}

export function parseHarnessesOverview(json: string): HarnessesOverview {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed) || typeof parsed.defaultId !== 'string' || !Array.isArray(parsed.harnesses)) {
    throw new TypeError('Invalid harnesses overview');
  }
  return {
    defaultId: parsed.defaultId,
    harnesses: parsed.harnesses.map((entry, index) => {
      if (!isPlainRecord(entry) || typeof entry.label !== 'string' || typeof entry.program !== 'string' ||
          typeof entry.serverUrl !== 'boolean' || typeof entry.isDefault !== 'boolean' ||
          typeof entry.available !== 'boolean' || !isHarnessAvailabilityStatus(entry.status) ||
          !nullableString(entry.version) || !nullableString(entry.detail) ||
          !nullableString(entry.executable) || !nullableString(entry.configured) ||
          !nullableString(entry.recoveryHint)) {
        throw new TypeError(`Invalid harness diagnostic at index ${index}`);
      }
      return {
        id: parseHarnessId(entry.id),
        label: entry.label,
        program: entry.program,
        serverUrl: entry.serverUrl,
        isDefault: entry.isDefault,
        available: entry.available,
        status: entry.status,
        version: entry.version,
        detail: entry.detail,
        executable: entry.executable,
        configured: entry.configured,
        recoveryHint: entry.recoveryHint,
      };
    }),
  };
}
