import type {OutputRef} from '../../../app/shared/api';
import type {Transcript} from '../../transcript/shared/api';

export type AgentPresence = 'live' | 'idle' | 'asleep';
export type ActivityTone = 'accent' | 'ok' | 'warn' | 'danger' | 'muted';

export interface AgentSummary {
  model?: string;
  modelShort?: string;
  totalTokens?: number;
  contextTokens?: number;
  contextWindow?: number;
  contextPercent?: number;
  cost?: number;
  costLabel?: string;
  activity?: string;
}

interface AgentDetailField {
  label: string;
  value: string;
  timestampMs?: number;
}

interface AgentDetailSection {
  title: string;
  fields: AgentDetailField[];
}

export interface AgentDetailsView {
  sections: AgentDetailSection[];
}

export interface AgentItem {
  nodeId: number;
  id?: string;
  childSessionId?: string;
  harness?: string;
  presence: AgentPresence;
  title: string;
  fullTitle?: string;
  statusLabel: string;
  tone: ActivityTone;
  running: boolean;
  pending: boolean;
  waitingForInput: boolean;
  waitingOn: boolean;
  delegatedAccess?: string;
  detached: boolean;
  exitCode?: number;
  elapsedMs?: number;
  output: string;
  outputPreview?: string;
  canOpen: boolean;
  canOpenSession: boolean;
  hasTranscript: boolean;
  canDetach: boolean;
  canStop: boolean;
  summary?: AgentSummary;
  details?: AgentDetailsView;
}

export interface BackgroundJobItem {
  nodeId: number;
  title: string;
  fullTitle?: string;
  statusLabel: string;
  tone: ActivityTone;
  running: boolean;
  exitCode?: number;
  elapsedMs?: number;
  detached: boolean;
  waitingOn: boolean;
  canStop: boolean;
  output: string;
  outputPreview?: string;
  fullOutput?: OutputRef;
}

export interface SessionActivitySnapshot {
  sessionId: string;
  waitBlocked: boolean;
  nowMs: number;
  agents: AgentItem[];
  jobs: BackgroundJobItem[];
}

export interface AgentTranscriptPayload {
  title: string;
  transcript: Transcript;
}

export type SessionTreeRowKind = 'session' | 'forkPoint' | 'turn';

export interface SessionTreeRow {
  rowId: string;
  kind: SessionTreeRowKind;
  depth: number;
  sessionId: string;
  label: string;
  harness?: string;
  delegated: boolean;
  isCurrent: boolean;
  onPath: boolean;
  hasChildren: boolean;
  turnNodeId?: number;
  seq?: number;
}

export interface SessionTreeSnapshot {
  currentId: string;
  rows: SessionTreeRow[];
}

export interface RewindResult {
  status: 'ok' | 'recovery';
  draft: string | null;
  message: string | null;
}

export interface BtwTurn {
  question: string;
  answer: string;
  status: string;
  error: string | null;
}

export interface BtwRecord {
  id: string;
  question: string;
  answer: string;
  status: string;
  error: string | null;
  followUps: BtwTurn[];
  updatedAt: number;
}

export interface BtwSnapshot {
  available: boolean;
  bound: boolean;
  running: boolean;
  reason: string | null;
  records: BtwRecord[];
}

export type HarnessAvailabilityStatus =
  | 'ready'
  | 'notInstalled'
  | 'unreachable'
  | 'incompatible'
  | 'failed'
  | 'unknown';

interface HarnessDiagnostic {
  id: string;
  label: string;
  program: string;
  serverUrl: boolean;
  isDefault: boolean;
  available: boolean;
  status: HarnessAvailabilityStatus;
  version: string | null;
  detail: string | null;
  executable: string | null;
  configured: string | null;
  recoveryHint: string | null;
}

export interface HarnessesOverview {
  defaultId: string;
  harnesses: HarnessDiagnostic[];
}

export interface SessionActivityApi {
  sessionActivity(sessionId: string): Promise<SessionActivitySnapshot>;
  sessionTimeline(sessionId: string, revision: string | null): Promise<TimelineUpdate>;
  sessionAgentTranscript(sessionId: string, nodeId: number): Promise<AgentTranscriptPayload>;
  sessionAgentTranscriptPreview(sessionId: string, nodeId: number): Promise<Transcript['messages']>;
  sessionAgentDetach(sessionId: string, nodeId: number): Promise<string>;
  sessionJobStop(sessionId: string, nodeId: number): Promise<void>;
  sessionTree(sessionId: string): Promise<SessionTreeSnapshot>;
  sessionTreeFork(sessionId: string, nodeId: number): Promise<string>;
  sessionTreeRewind(sessionId: string, nodeId: number): Promise<RewindResult>;
  sessionBtw(sessionId: string): Promise<BtwSnapshot>;
  sessionBtwAsk(sessionId: string, question: string, recordId: string | null): Promise<BtwRecord>;
  sessionBtwCancel(sessionId: string, recordId: string | null): Promise<boolean>;
  harnessesOverview(): Promise<HarnessesOverview>;
  harnessesSetDefault(id: string): Promise<HarnessesOverview>;
  harnessesChooseExecutable(id: string): Promise<HarnessesOverview>;
  harnessesResetExecutable(id: string): Promise<HarnessesOverview>;
}

export interface ActivityRow {
  id: string;
  kind: 'turn' | 'model' | 'call' | 'job' | 'decision' | 'error' | 'compaction';
  turn?: string;
  parent?: string;
  chat?: string;
  ancestors: string[];
  label: string;
  status?: string;
  started?: number;
  ended?: number;
  durationMs?: number;
  detail?: string;
  covers?: string[];
  context?: {used?: number; window?: number; estimated?: boolean};
  usageGroup?: string;
  usage?: {mode: 'step' | 'cumulative'; input?: number; output?: number; total?: number; cacheRead?: number; cacheWrite?: number};
}

export interface TimelineUpdate {
  revision: string;
  reset: boolean;
  rows: ActivityRow[];
  removed: string[];
  live: boolean;
  harness: string;
}
