import type { PendingDecision, SessionRow, Transcript } from './api';
import { parseLayout, type LayoutState, type Tile } from '../renderer/tiling/model';

const MAX_MESSAGE_LENGTH = 65_536;
const MAX_ANSWER_VALUES = 256;
const MAX_ANSWER_LENGTH = 1_048_576;
const MAX_DECISION_ID = '18446744073709551615';

export const MAX_LAYOUT_BYTES = 8_192;
export const RENDERER_URL_ARG = '--omgui-renderer-url=';

export interface Request<Args extends unknown[]> {
  channel: string;
  parse(args: readonly unknown[]): Args;
}

function request<Args extends unknown[]>(
  name: string,
  arity: number,
  parse: (args: readonly unknown[]) => Args,
): Request<Args> {
  return {
    channel: `omgui:${name}`,
    parse(args) {
      if (args.length !== arity) throw new TypeError(`${name} expects ${arity} arguments`);
      return parse(args);
    },
  };
}

export function parseSessionId(value: unknown): string {
  // Match the local journal store's filename-safe session IDs.
  if (typeof value !== 'string' || value.length === 0 || value.length > 128 ||
      value.startsWith('.') || /[^A-Za-z0-9_.-]/.test(value)) {
    throw new TypeError('Invalid session ID');
  }
  return value;
}

function isHarnessId(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= 64 &&
    !/[^A-Za-z0-9_-]/.test(value);
}

function parseHarnessId(value: unknown): string {
  if (!isHarnessId(value)) throw new TypeError('Invalid harness ID');
  return value;
}

function parseMessage(value: unknown): string {
  if (typeof value !== 'string' || value.length > MAX_MESSAGE_LENGTH ||
      !/\S/.test(value) || value.includes('\0')) {
    throw new TypeError(`Invalid message: expected nonblank text of at most ${MAX_MESSAGE_LENGTH} characters without NUL`);
  }
  return value;
}

function isDecisionId(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= MAX_DECISION_ID.length &&
    !/[^0-9]/.test(value) && value[0] !== '0' &&
    (value.length < MAX_DECISION_ID.length || value <= MAX_DECISION_ID);
}

function parseAnswer([id, decision, values, reason]: readonly unknown[]): [string, string, string[], string] {
  if (!isDecisionId(decision)) throw new TypeError('Invalid decision ID');
  if (!Array.isArray(values) || values.length > MAX_ANSWER_VALUES ||
      typeof reason !== 'string' || reason.length > MAX_ANSWER_LENGTH || reason.includes('\0')) {
    throw new TypeError('Invalid decision answer');
  }
  let totalLength = reason.length;
  for (const value of values) {
    if (typeof value !== 'string' || value.length > MAX_ANSWER_LENGTH - totalLength || value.includes('\0')) {
      throw new TypeError('Invalid decision answer');
    }
    totalLength += value.length;
  }
  return [parseSessionId(id), decision, values, reason];
}

function requireLayout(value: unknown): LayoutState {
  const layout = parseLayout(value);
  if (!layout) throw new TypeError('Invalid desktop layout');
  return layout;
}

export function parseStoredLayout(bytes: Uint8Array): LayoutState | null {
  if (bytes.length > MAX_LAYOUT_BYTES) return null;
  try {
    return parseLayout(JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes)));
  } catch {
    return null;
  }
}

function parseTile(value: unknown): Tile {
  if (value === 'sidebar' || value === 'chat' || value === 'composer' || value === 'decisions') return value;
  throw new TypeError('Invalid desktop tile');
}

export const requests = {
  listSessions: request<[]>('listSessions', 0, () => []),
  transcript: request<[string]>('transcript', 1, ([id]) => [parseSessionId(id)]),
  harnesses: request<[]>('harnesses', 0, () => []),
  startSession: request<[string]>('startSession', 1, ([harness]) => [parseHarnessId(harness)]),
  send: request<[string, string]>('send', 2, ([id, text]) => [parseSessionId(id), parseMessage(text)]),
  interrupt: request<[string]>('interrupt', 1, ([id]) => [parseSessionId(id)]),
  answer: request('answer', 4, parseAnswer),
  loadLayout: request<[]>('loadLayout', 0, () => []),
  saveLayout: request<[LayoutState]>('saveLayout', 1, ([layout]) => [requireLayout(layout)]),
  authorizeTileWindow: request<[Tile]>('authorizeTileWindow', 1, ([tile]) => [parseTile(tile)]),
};

export function assertRendererSender(
  senderIsMainFrame: boolean,
  senderURL: string | undefined,
  expectedURL: string,
): void {
  if (!senderIsMainFrame || senderURL !== expectedURL) {
    throw new Error('Unauthorized desktop IPC sender');
  }
}

interface TileWindowRequest {
  url: string;
  frameName: string;
  features: string;
  disposition: string;
  postBody?: unknown;
}

// Electron's public handler has neither the opener frame nor a gesture flag.
// Require a short-lived, single-use name issued after authenticating both in IPC.
export function tileWindowPolicy() {
  let grant: { tile: Tile; frameName: string; until: number } | undefined;
  return {
    authorize(tile: Tile, nonce: string, now: number): string {
      const frameName = `omgui-tile-${tile}-${nonce}`;
      grant = { tile, frameName, until: now + 1_000 };
      return frameName;
    },
    take({ url, frameName, features, disposition, postBody }: TileWindowRequest, now: number): Tile | null {
      const pending = grant;
      grant = undefined;
      return pending && now < pending.until && frameName === pending.frameName &&
        url === 'about:blank' && features === '' && postBody == null &&
        (disposition === 'foreground-tab' || disposition === 'new-window')
        ? pending.tile
        : null;
    },
  };
}

export function parseSessionRows(json: string): SessionRow[] {
  const rows: unknown = JSON.parse(json);
  if (!Array.isArray(rows)) throw new TypeError('Expected a session row array');

  return rows.map((row: unknown, index) => {
    if (typeof row !== 'object' || row === null || Array.isArray(row)) {
      throw new TypeError(`Invalid session row at index ${index}`);
    }

    const { id, title, project, harness, node, waiting, bound, updated, seq } = row as Record<string, unknown>;
    if (
      typeof id !== 'string' ||
      typeof title !== 'string' ||
      (project !== null && typeof project !== 'string') ||
      (harness !== null && typeof harness !== 'string') ||
      typeof node !== 'string' ||
      typeof waiting !== 'boolean' ||
      typeof bound !== 'boolean' ||
      typeof updated !== 'number' || !Number.isInteger(updated) ||
      typeof seq !== 'number' || !Number.isInteger(seq) || seq < 0
    ) {
      throw new TypeError(`Invalid session row at index ${index}`);
    }

    return { id, title, project, harness, node, waiting, bound, updated };
  });
}

export function parseHarnesses(json: string): string[] {
  const ids: unknown = JSON.parse(json);
  if (!Array.isArray(ids) || !ids.every(isHarnessId)) throw new TypeError('Invalid harness list');
  return ids;
}

function parsePendingDecision(value: unknown, index: number): PendingDecision {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError(`Invalid pending decision at index ${index}`);
  }
  const { id, kind, title, body, options, multi, fields } = value as Record<string, unknown>;
  if (!isDecisionId(id) || typeof kind !== 'string' || typeof title !== 'string' ||
      typeof body !== 'string' || !Array.isArray(options) || typeof multi !== 'boolean' ||
      (fields !== null && typeof fields !== 'string')) {
    throw new TypeError(`Invalid pending decision at index ${index}`);
  }
  return {
    id, kind, title, body, multi, fields,
    options: options.map((option: unknown) => {
      if (typeof option !== 'object' || option === null || Array.isArray(option) ||
          !('value' in option) || typeof option.value !== 'string' ||
          !('label' in option) || typeof option.label !== 'string') {
        throw new TypeError(`Invalid option for pending decision at index ${index}`);
      }
      return { value: option.value, label: option.label };
    }),
  };
}

export function parseTranscript(json: string): Transcript {
  const transcript: unknown = JSON.parse(json);
  if (typeof transcript !== 'object' || transcript === null || Array.isArray(transcript)) {
    throw new TypeError('Invalid transcript');
  }
  const { messages, status, working, decisions } = transcript as Record<string, unknown>;
  if (!Array.isArray(messages) || typeof status !== 'string' || typeof working !== 'boolean' || !Array.isArray(decisions)) {
    throw new TypeError('Invalid transcript');
  }

  return {
    messages: messages.map((message: unknown, index) => {
      if (typeof message !== 'object' || message === null || Array.isArray(message)) {
        throw new TypeError(`Invalid transcript message at index ${index}`);
      }
      const { id, role, text } = message as Record<string, unknown>;
      if (typeof id !== 'string' || typeof role !== 'string' || typeof text !== 'string') {
        throw new TypeError(`Invalid transcript message at index ${index}`);
      }
      return { id, role, text };
    }),
    status,
    working,
    decisions: decisions.map(parsePendingDecision),
  };
}
