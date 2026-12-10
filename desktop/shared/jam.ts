import {parseSessionId, request} from './ipc';

export type JamNodeDefinition =
  | {kind: 'agent'; agent: string | null; harness: string | null; prompt: string; description: string | null}
  | {kind: 'program'; argv: string[] | null; shell: string | null; description: string | null}
  | {kind: 'graph'; graph: string; description: string | null};

export type JamNodeRuntime =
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

export interface JamRun {
  id: string;
  title: string;
  state: string;
  outcome: string | null;
  nodes: JamNode[];
  edges: {from: string; to: string; label: string; maxVisits?: number}[];
  positions: Record<string, [number, number]>;
  activity: {at: number; text: string}[];
}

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

export type JamAction =
  | {kind: 'post'; channel: string; title: string; body: string}
  | {kind: 'reply'; post: string; body: string}
  | {kind: 'read'; ids: string[]}
  | {kind: 'channel'; name: string; members: string[]}
  | {kind: 'place'; run: string; node: string; position: [number, number]}
  | {kind: 'resetLayout'; run: string}
  | {kind: 'pause' | 'resume' | 'cancel' | 'rerun'; run: string};

function text(value: unknown, max: number) {
  if (typeof value !== 'string' || value.length > max || /[\0\uD800-\uDFFF]/u.test(value)) {
    throw new TypeError('Invalid Jam text');
  }
  return value;
}

function ids(value: unknown) {
  if (!Array.isArray(value) || value.length > 65_536) throw new TypeError('Invalid Jam IDs');
  return Array.from(value, id => text(id, 256));
}

function parseAction(value: unknown): JamAction {
  if (!value || typeof value !== 'object') throw new TypeError('Invalid Jam action');
  const action = value as Record<string, unknown>;
  const {kind} = action;
  switch (kind) {
    case 'post': return {kind, channel: text(action.channel, 1024), title: text(action.title, 200), body: text(action.body, 8192)};
    case 'reply': return {kind, post: text(action.post, 256), body: text(action.body, 8192)};
    case 'read': return {kind, ids: ids(action.ids)};
    case 'channel': return {kind, name: text(action.name, 1024), members: ids(action.members)};
    case 'place': {
      const {position} = action;
      if (!Array.isArray(position) || position.length !== 2 || !position.every(Number.isFinite)) {
        throw new TypeError('Invalid Jam node position');
      }
      return {kind, run: parseSessionId(action.run), node: text(action.node, 4096), position: [position[0], position[1]]};
    }
    case 'resetLayout': return {kind, run: parseSessionId(action.run)};
    case 'pause': case 'resume': case 'cancel': case 'rerun': return {kind, run: parseSessionId(action.run)};
    default: throw new TypeError('Unknown Jam action');
  }
}

export interface JamApi {
  jamSnapshot(sessionId: string, revision: string | null): Promise<JamSnapshot | null>;
  jamAction(sessionId: string, action: JamAction): Promise<void>;
}

export const jamRequests = {
  jamSnapshot: request<[string, string | null]>('jamSnapshot', 2, ([sessionId, revision]) => {
    if (revision !== null && (typeof revision !== 'string' || !/^[A-Za-z0-9_.-]{1,128}:[0-9]{1,20}$/.test(revision))) {
      throw new TypeError('Invalid Jam revision');
    }
    return [parseSessionId(sessionId), revision];
  }),
  jamAction: request<[string, JamAction]>('jamAction', 2, ([sessionId, action]) => [parseSessionId(sessionId), parseAction(action)]),
};
