export type {
  AccountAuth, AccountCredential, AccountLoginPhase, AccountLoginPrompt, AccountLoginState,
  AccountProviderEntry, AccountProviderKey, AccountRemovalKind, AccountSignOutResult,
} from '../../features/accounts/shared/accounts';
import type {BusySendMode} from '../../features/preferences/shared/preferences';
import type {MermaidPreview} from '../../features/mermaid/shared/mermaid';
import type {FeatureApi} from './features';
import type {InspectedImage, LocalImageStatus} from '../../features/images/shared/localImage';
import type {NotesCloseAnswer, ProjectNote} from '../../features/notes/shared/notes';
import type {SessionLaunchChoices} from '../../features/session-controls/shared/sessionControls';
import type {WebAccessApi} from '../../features/web/shared/webAccess';
import type {Tile} from '../../features/tiling/shared/layout';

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

export const MAX_USER_TILE_TITLE_BYTES = 128;
export const MAX_USER_TILE_SOURCE_BYTES = 65_536;

export interface UserTileInput {
  id: string;
  title: string;
  source: string;
  sessionRead: boolean;
}

export interface UserTileDef extends UserTileInput {
  multiple: boolean;
  granted: boolean;
  revision: string;
}

export interface UnavailableUserTile {
  id: string;
  title: string;
  scriptPath: string;
}

export interface UserTileCatalog {
  revision: string;
  definitions: UserTileDef[];
  unavailable: UnavailableUserTile[];
  notices: string[];
}

export interface TileNode {
  type: string;
  id?: string;
  props?: Record<string, unknown>;
  children?: TileNode[];
}

export interface TileEvent {
  kind: 'press' | 'toggle' | 'change' | 'submit' | 'select' | 'sort' | 'expand';
  id: string;
  value: unknown;
}

export type DeliveryOutcome =
  | {state: 'accepted'}
  | {state: 'withdrawn'}
  | {state: 'rejected' | 'unconfirmed'; message: string};

export type SendOutcome = Exclude<DeliveryOutcome, {state: 'withdrawn'}> | {state: 'queued'; receipt: string; rowId: string};

export type {WebAccessApi, WebState} from '../../features/web/shared/webAccess';

export interface OmguiApi extends FeatureApi {
  readonly webAccess?: WebAccessApi;
  readonly fastRefresh?: {enabled: boolean; toggle(): Promise<void>};
  listSessions(): Promise<SessionRow[]>;
  watchSessionChanges(listener: (changes: SessionChanges | null) => void): () => void;
  listSessionPins(): Promise<string[]>;
  setSessionPinned(id: string, pinned: boolean): Promise<void>;
  listProjectPins(): Promise<string[]>;
  setProjectPinned(project: string, pinned: boolean): Promise<void>;
  renameProject(from: string, to: string): Promise<void>;
  deleteProject(project: string): Promise<void>;
  renameSession(id: string, title: string): Promise<void>;
  moveSession(id: string, project: string | null): Promise<void>;
  deleteSession(id: string): Promise<void>;
  transcript(id: string): Promise<Transcript>;
  renderMermaidPreview(source: string): Promise<MermaidPreview>;
  copyFullOutput(id: string, callId: string): Promise<{status: 'copied' | 'unavailable'}>;
  sentImage(id: string, key: string): Promise<Uint8Array | null>;
  harnesses(target?: 'omp2'): Promise<HarnessChoice[]>;
  startSession(harness: string, choices?: SessionLaunchChoices, project?: string): Promise<SessionStartResult>;
  reconnectSession(id: string): Promise<void>;
  send(id: string, text: string, images?: Uint8Array[], mode?: BusySendMode, files?: PromptFile[], turn?: string): Promise<SendOutcome>;
  awaitDelivery(id: string, receipt: string): Promise<DeliveryOutcome>;
  withdrawQueuedMessage(id: string, receipt: string): Promise<void>;
  answer(id: string, decision: string, values: string[], reason: string): Promise<void>;
  interrupt(id: string): Promise<void>;
  backgroundMode(): Promise<boolean>;
  setBackgroundMode(enabled: boolean): Promise<void>;
  quitApp(): Promise<void>;
  loadLayout(): Promise<unknown>;
  saveLayout(state: unknown): Promise<void>;
  authorizeTileWindow(tile: Tile): string | null;
  userTiles(revision: string | null): Promise<UserTileCatalog | null>;
  userTilePreview(source: string, sessionRead: boolean): Promise<TileNode>;
  saveUserTile(definition: UserTileInput): Promise<void>;
  grantUserTile(id: string, allow: boolean): Promise<void>;
  runUserTile(instance: string, session: string | null, event: TileEvent | null, revision: string): Promise<TileNode>;
  probeSessionImage(id: string, destination: string): Promise<LocalImageStatus>;
  readSessionImage(id: string, destination: string): Promise<InspectedImage | null>;
  listNoteProjects(): Promise<string[]>;
  chooseNoteProject(): Promise<string | null>;
  loadProjectNote(project: string): Promise<ProjectNote>;
  saveProjectNote(project: string, revision: string, text: string, shared: boolean): Promise<ProjectNote>;
  onNotesCloseRequested(listener: (id: number) => void): () => void;
  answerNotesClose(id: number, answer: NotesCloseAnswer): Promise<void>;
}

declare global {
  interface Window {
    readonly omgui: OmguiApi;
  }
}
