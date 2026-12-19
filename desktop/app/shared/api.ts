export interface HarnessChoice {
  id: string;
  unavailableReason: string | null;
  deferred?: true;
}

export type SessionStartResult =
  | {status: 'started'; session: string}
  | {status: 'canceled'}
  | {status: 'project-repaired'; folder: string};

export interface SessionRow {
  id: string;
  title: string;
  project: string | null;
  delegated?: boolean;
  harness: string | null;
  node: string;
  waiting: boolean;
  working?: boolean;
  done?: boolean;
  bound: boolean;
  updated: number;
}

export interface TranscriptDelta {
  session: string;
  stream: string;
  from: number;
  to: number;
  id: string;
  role: 'assistant' | 'reasoning';
  text: string;
}

export interface SessionChanges {
  cursor: string;
  resync: boolean;
  changed: readonly string[];
  removed: readonly string[];
  deltas?: readonly TranscriptDelta[];
}

const noStateChanges: readonly string[] = [];
export function sessionStateIds({changed, deltas}: Pick<SessionChanges, 'changed' | 'deltas'>) {
  if (!deltas?.length) return changed;
  if (changed.length === 1) return noStateChanges;
  const textOnly = new Set(deltas.map(delta => delta.session));
  return changed.filter(id => !textOnly.has(id));
}

export interface PendingDecision {
  id: string;
  kind: string;
  title: string;
  body: string;
  options: { value: string; label: string }[];
  multi: boolean;
  fields: string | null;
  target: string | null;
  sessionScope: string | null;
  status: 'waiting' | 'cancelled';
  reason: string | null;
}

export interface SentImage {
  key: string | null;
  label: string;
}

export interface PromptFile {
  name: string;
  bytes: Uint8Array;
}

export interface SentFile {
  name: string;
  kind: string;
  bytes: number;
}

export interface TranscriptActivityPreview {
  kind: 'command' | 'edit' | 'write';
  input: string;
  output: string;
  path?: string;
  startedAt?: number;
}

export type FullOutputRef = {callId: string} | {status: 'unavailable'};

export interface TranscriptActivity {
  kind: 'file' | 'search' | 'command' | 'agent' | 'tool' | 'thought';
  label: string;
  status: 'pending' | 'awaiting-approval' | 'running' | 'streaming' | 'done' | 'error' | 'denied' | 'cancelled' | null;
  durationMs: number | null;
  preview?: TranscriptActivityPreview;
  fullOutput?: FullOutputRef;
}

export interface ComposerActivity {
  kind: 'thinking' | 'tool' | 'retry';
  detail?: string;
}

export interface TranscriptTodo {
  id: string;
  text: string;
  state: 'pending' | 'in_progress' | 'done' | 'blocked' | 'cancelled';
  phase?: string;
}

export interface ComposerCommand {
  name: string;
  description?: string;
  aliases?: readonly string[];
}

export interface Transcript {
  stream?: string;
  cwd?: string;
  branch?: string;
  mode?: string;
  model?: string;
  messages: { id: string; role: string; text: string; images?: SentImage[]; files?: SentFile[]; activity?: TranscriptActivity }[];
  status: string;
  working: boolean;
  activeTurn?: string;
  disconnect?: string;
  composerActivity?: ComposerActivity;
  commands?: readonly ComposerCommand[];
  todos?: TranscriptTodo[];
  decisions: PendingDecision[];
}

export type DeliveryOutcome =
  | {state: 'accepted'}
  | {state: 'withdrawn'}
  | {state: 'rejected' | 'unconfirmed'; message: string};

export type SendOutcome = Exclude<DeliveryOutcome, {state: 'withdrawn'}> | {state: 'queued'; receipt: string; rowId: string};

export interface HostApi {
  readonly host: 'desktop' | 'web';
}

export interface WorkspaceApi {
  listSessions(): Promise<SessionRow[]>;
  watchSessionChanges(listener: (changes: SessionChanges | null) => void): () => void;
  listSessionPins(): Promise<string[]>;
  setSessionPinned(id: string, pinned: boolean): Promise<void>;
  listProjectPins(): Promise<string[]>;
  setProjectPinned(project: string, pinned: boolean): Promise<void>;
  answer(id: string, decision: string, values: string[], reason: string): Promise<void>;
}
