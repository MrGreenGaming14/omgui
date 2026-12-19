export type JamLibraryRequest =
  | {kind: 'list'}
  | {kind: 'open'; name: string}
  | {kind: 'save'; from: string; name: string; source: string}
  | {kind: 'run'; name: string; source: string};

export interface JamLibraryResult {names: string[]; source?: string}

type JamNodeDefinition =
  | {kind: 'agent'; agent: string | null; harness: string | null; prompt: string; description: string | null}
  | {kind: 'program'; argv: string[] | null; shell: string | null; description: string | null}
  | {kind: 'graph'; graph: string; description: string | null};

type JamNodeRuntime =
  | {kind: 'agent'; agent: string | null; harness: string; prompt: string}
  | {kind: 'program'; argv: string[] | null; shell: string | null; command: string | null; commandState: 'pending' | 'dispatched' | null};

export interface JamNode {
  id: string;
  label: string;
  state: string;
  detail: string;
  definition: JamNodeDefinition | null;
  runtime: JamNodeRuntime | null;
}

export interface JamIncident {
  id: number;
  path: string;
  kind: string;
  detail: string;
  at: number;
  resolved: string | null;
  options: string[];
}

interface JamRunHeader {
  id: string;
  title: string;
  state: string;
  outcome: string | null;
  openIncidents: number;
}

export interface DetailedJamRun extends JamRunHeader {
  detailed: true;
  nodes: JamNode[];
  edges: {from: string; to: string; label: string; maxVisits?: number}[];
  positions: Record<string, [number, number]>;
  activity: {at: number; text: string}[];
  incidents: JamIncident[];
}

export type JamRun = DetailedJamRun | (JamRunHeader & {
  detailed: false;
  nodes?: never;
  edges?: never;
  positions?: never;
  activity?: never;
  incidents?: never;
});

export interface JamSnapshot {
  revision: string;
  root: string | null;
  channels: {name: string; private: boolean; memberIds?: string[]}[];
  members: {id: string; label: string; state: string; status: string; updated: number}[];
  posts: {
    id: string; channel: string; title: string; body: string; author: string; created: number;
    unread: boolean; mentioned: boolean; unreadCount: number; mentionCount: number;
    replies: {id: string; author: string; body: string; created: number}[];
  }[];
  runs: JamRun[];
}

export interface JamProgram {
  path: string;
  visit: number;
  command: string | null;
  cwd: string | null;
  token: string | null;
  state: string;
  outcome: string | null;
  exit: number | null;
  output: string | null;
}

export interface JamReviews {
  revision: string;
  run?: string;
  title?: string;
  paused?: boolean;
  programs: JamProgram[];
}

export type JamAction =
  | {kind: 'post'; channel: string; title: string; body: string}
  | {kind: 'reply'; post: string; body: string}
  | {kind: 'read'; ids: string[]}
  | {kind: 'channel'; name: string; members: string[]}
  | {kind: 'place'; run: string; node: string; position: [number, number]}
  | {kind: 'resetLayout'; run: string}
  | {kind: 'pause' | 'resume' | 'cancel' | 'rerun'; run: string}
  | {kind: 'review'; run: string; path: string; token: string; allow: boolean}
  | {kind: 'resolve'; run: string; incident: number; action: 'retry' | 'skip' | 'fail'; outcome?: string};

export interface JamApi {
  jamLibrary(sessionId: string, action: JamLibraryRequest): Promise<JamLibraryResult>;
  jamReviews(sessionId: string, revision: string | null, waitMs: number): Promise<JamReviews | null>;
  jamSnapshot(sessionId: string, revision: string | null, detail: string | null, waitMs: number): Promise<JamSnapshot | null>;
  jamAction(sessionId: string, action: JamAction): Promise<void>;
}

export function jamNoticeLabel(text: string) {
  if (text.startsWith('Jam board pings:')) {
    let count = 0;
    for (const line of text.split('\n')) if (line.startsWith('- ')) count++;
    return `Jam board · ${count} ${count === 1 ? 'ping' : 'pings'}`;
  }
  return text.startsWith('Jam incident ') ? 'Jam incident' : 'Jam notice';
}

export const jamNotices = {jam: jamNoticeLabel};

export const jamTiles = {
  jam: {title: 'Jam', icon: 'folder', lifecycle: 'pause'},
  'jam.board': {title: 'Jam Board', icon: 'chat', lifecycle: 'pause'},
  'jam.graph': {title: 'Jam Graph', icon: 'viewColumns', lifecycle: 'pause'},
} as const;

const jamActions = ['jamLibrary', 'jamReview'] as const;

export const jamGestures = {
  jam: jamActions, 'jam.graph': jamActions, 'jam.board': jamActions,
  chat: ['jamReview'], decisions: ['jamReview'],
} as const;
