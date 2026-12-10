import {parseSessionId} from './ipc';

export interface SessionLaunchChoices {
  model?: string;
  role?: string;
  permission?: string;
}

export type SessionControlSelection =
  | {kind: 'model' | 'role' | 'permission'; value: string}
  | {kind: 'resetModel'};

export interface SessionControlState {
  harness: string;
  model: string | null;
  role: string | null;
  permission: string | null;
  delegatedAccess: string | null;
  models: {id: string; name: string}[];
  roles: string[];
  permissions: string[];
  bound: boolean;
  modelPending: boolean;
  permissionOnResume: boolean;
  modelUnavailable: string | null;
  rolesUnavailable: string | null;
}

export interface SessionControlsApi {
  sessionControls(session: string | null, harness: string | null, catalog: boolean): Promise<SessionControlState>;
  sessionControlsSet(session: string, selection: SessionControlSelection): Promise<string | null>;
}

function plainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null &&
    (Object.getPrototypeOf(value) === Object.prototype || Object.getPrototypeOf(value) === null);
}

const limits = {model: 512, role: 128, permission: 64} as const;
function choice(kind: keyof typeof limits, value: unknown): string {
  if (typeof value !== 'string' || !value || value.trim() !== value ||
      /[\u0000-\u001f\u007f-\u009f\ud800-\udfff]/u.test(value) ||
      new TextEncoder().encode(value).length > limits[kind]) {
    throw new TypeError(`Invalid ${kind} selection`);
  }
  return value;
}

export function parseSessionLaunchChoices(value: unknown): SessionLaunchChoices | undefined {
  if (value === undefined) return undefined;
  if (!plainRecord(value) || Reflect.ownKeys(value).some(key =>
    key !== 'model' && key !== 'role' && key !== 'permission')) {
    throw new TypeError('Invalid session launch choices');
  }
  if (Object.hasOwn(value, 'model') && Object.hasOwn(value, 'role')) {
    throw new TypeError('Choose either a model or a role');
  }
  const result: SessionLaunchChoices = {};
  for (const kind of ['model', 'role', 'permission'] as const) {
    if (Object.hasOwn(value, kind)) result[kind] = choice(kind, value[kind]);
  }
  return result;
}

const readRequest = {
  channel: 'omgui:sessionControls',
  parse(args: readonly unknown[]): [string | null, string | null, boolean] {
    const [session, harness, catalog] = args;
    if (args.length !== 3 || typeof catalog !== 'boolean' ||
        (harness !== null && (typeof harness !== 'string' || !/^[A-Za-z0-9_-]{1,64}$/.test(harness))) ||
        (session === null && harness === null)) {
      throw new TypeError('Invalid session controls target');
    }
    return [session === null ? null : parseSessionId(session), harness, catalog];
  },
};

const setRequest = {
  channel: 'omgui:sessionControlsSet',
  parse(args: readonly unknown[]): [string, SessionControlSelection] {
    const [session, selection] = args;
    if (args.length !== 2 || !plainRecord(selection) || !Object.hasOwn(selection, 'kind')) {
      throw new TypeError('Invalid session control selection');
    }
    const {kind, value} = selection;
    const id = parseSessionId(session);
    if (kind === 'resetModel' && Reflect.ownKeys(selection).length === 1) return [id, {kind}];
    if (Reflect.ownKeys(selection).length !== 2 || !Object.hasOwn(selection, 'value')) {
      throw new TypeError('Invalid session control selection');
    }
    if (kind !== 'model' && kind !== 'role' && kind !== 'permission') {
      throw new TypeError('Unknown session control');
    }
    return [id, {kind, value: choice(kind, value)}];
  },
};

export const sessionControlsRequests = {sessionControls: readRequest, sessionControlsSet: setRequest};
