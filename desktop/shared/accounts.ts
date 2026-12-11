import type {Request} from './ipc';

export const ACCOUNTS_MAX_WAIT_MS = 30_000;
export const ACCOUNTS_POLL_WAIT_MS = 15_000;
export const ACCOUNTS_MAX_INPUT_LENGTH = 16_384;
export const ACCOUNTS_MAX_URL_LENGTH = 8_192;

export interface AccountProviderKey {
  harness: string;
  provider: string;
}

export type AccountRemovalKind = 'listed' | 'command' | 'unsupported';

export type AccountAuth =
  | {kind: 'login'; signedIn: boolean; account: string | null}
  | {kind: 'apiKey'; configuredVia: string | null; instructions: string}
  | {kind: 'unavailable'; reason: string};

export interface AccountProviderEntry {
  key: AccountProviderKey;
  name: string;
  harnessName: string;
  removal: AccountRemovalKind;
  auth: AccountAuth;
}

export type AccountLoginPhase = 'starting' | 'browser' | 'succeeded' | 'failed' | 'cancelled';

export interface AccountLoginPrompt {
  message: string;
  placeholder: string | null;
}

export interface AccountLoginState {
  sessionId: string;
  seq: number;
  phase: AccountLoginPhase;
  displayUrl: string | null;
  hasCopyUrl: boolean;
  instructions: string | null;
  progress: string | null;
  prompt: AccountLoginPrompt | null;
  account: string | null;
  error: string | null;
}

export interface NativeAccountLoginState {
  sessionId: string;
  seq: number;
  phase: AccountLoginPhase;
  url: string | null;
  copyUrl: string | null;
  urlSeq: number | null;
  autoOpen: boolean;
  instructions: string | null;
  progress: string | null;
  prompt: AccountLoginPrompt | null;
  account: string | null;
  error: string | null;
}

export interface AccountCredential {
  ticket: string;
  label: string;
  detail: string;
  active: boolean;
}

export interface AccountSignOutResult {
  remainingSource: string | null;
}

export interface AccountsApi {
  accountsList(): Promise<AccountProviderEntry[]>;
  accountsLogin(key: AccountProviderKey): Promise<AccountLoginState>;
  accountsLoginUpdates(sessionId: string, knownSeq: number | null, waitMs: number): Promise<AccountLoginState | null>;
  accountsLoginInput(sessionId: string, text: string): Promise<void>;
  accountsLoginCancel(sessionId: string): Promise<void>;
  accountsLoginOpenUrl(sessionId: string): Promise<void>;
  accountsLoginCopyUrl(sessionId: string): Promise<void>;
  accountsCredentials(key: AccountProviderKey): Promise<AccountCredential[]>;
  accountsSignOut(key: AccountProviderKey, ticket: string): Promise<AccountSignOutResult>;
}

function request<Args extends unknown[]>(
  method: keyof AccountsApi,
  arity: number,
  parse: (args: readonly unknown[]) => Args,
): Request<Args> {
  return {
    channel: `omgui:${method}`,
    parse(args) {
      if (args.length !== arity) throw new TypeError(`${method} expects ${arity} arguments`);
      return parse(args);
    },
  };
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) return false;
  const proto: unknown = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function hasExactKeys(value: unknown, keys: readonly string[]): value is Record<string, unknown> {
  return isPlainRecord(value) && Reflect.ownKeys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key));
}

function isAccountKeyPart(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= 128 &&
    !value.startsWith('.') && !/[^A-Za-z0-9._-]/.test(value);
}

export function parseAccountProviderKey(value: unknown): AccountProviderKey {
  if (!hasExactKeys(value, ['harness', 'provider']) ||
      !isAccountKeyPart(value.harness) || !isAccountKeyPart(value.provider)) {
    throw new TypeError('Invalid account provider key');
  }
  return {harness: value.harness, provider: value.provider};
}

export function parseAccountToken(value: unknown, label = 'account session ID'): string {
  if (typeof value !== 'string' || !/^[0-9a-f]{32}$/.test(value)) {
    throw new TypeError(`Invalid ${label}`);
  }
  return value;
}

function parseKnownSeq(value: unknown): number | null {
  if (value === null) return null;
  if (typeof value === 'number' && Number.isInteger(value) && value >= 0 && value <= 0xffff_ffff) {
    return value;
  }
  throw new TypeError('Invalid account login sequence');
}

function parseWaitMs(value: unknown): number {
  if (typeof value === 'number' && Number.isInteger(value) && value >= 0 && value <= ACCOUNTS_MAX_WAIT_MS) {
    return value;
  }
  throw new TypeError('Invalid account login wait timeout');
}

function parseLoginInput(value: unknown): string {
  if (typeof value !== 'string' || !value.trim() || value.length > ACCOUNTS_MAX_INPUT_LENGTH ||
      value.includes('\0') || /[\uD800-\uDFFF]/u.test(value)) {
    throw new TypeError('Invalid account login input');
  }
  return value;
}

export const accountsRequests = {
  accountsList: request('accountsList', 0, (): [] => []),
  accountsLogin: request('accountsLogin', 1, ([key]): [AccountProviderKey] => [parseAccountProviderKey(key)]),
  accountsLoginUpdates: request('accountsLoginUpdates', 3, ([sessionId, knownSeq, waitMs]): [string, number | null, number] => [
    parseAccountToken(sessionId, 'login session ID'),
    parseKnownSeq(knownSeq),
    parseWaitMs(waitMs),
  ]),
  accountsLoginInput: request('accountsLoginInput', 2, ([sessionId, text]): [string, string] => [
    parseAccountToken(sessionId, 'login session ID'),
    parseLoginInput(text),
  ]),
  accountsLoginCancel: request('accountsLoginCancel', 1, ([sessionId]): [string] => [
    parseAccountToken(sessionId, 'login session ID'),
  ]),
  accountsLoginOpenUrl: request('accountsLoginOpenUrl', 1, ([sessionId]): [string] => [
    parseAccountToken(sessionId, 'login session ID'),
  ]),
  accountsLoginCopyUrl: request('accountsLoginCopyUrl', 1, ([sessionId]): [string] => [
    parseAccountToken(sessionId, 'login session ID'),
  ]),
  accountsCredentials: request('accountsCredentials', 1, ([key]): [AccountProviderKey] => [parseAccountProviderKey(key)]),
  accountsSignOut: request('accountsSignOut', 2, ([key, ticket]): [AccountProviderKey, string] => [
    parseAccountProviderKey(key),
    parseAccountToken(ticket, 'sign-out ticket'),
  ]),
};

export function isSafeHttpUrl(value: unknown): value is string {
  if (typeof value !== 'string' || value.length === 0 || value.length > ACCOUNTS_MAX_URL_LENGTH ||
      /[\s\p{Cc}\uD800-\uDFFF]/u.test(value)) {
    return false;
  }
  try {
    const parsed = new URL(value);
    return parsed.protocol === 'https:' || parsed.protocol === 'http:';
  } catch {
    return false;
  }
}

function optionalString(value: unknown): value is string | null {
  return value === null || typeof value === 'string';
}

function isRemovalKind(value: unknown): value is AccountRemovalKind {
  return value === 'listed' || value === 'command' || value === 'unsupported';
}

function parseAuth(value: unknown): AccountAuth {
  if (!isPlainRecord(value)) throw new TypeError('Invalid account auth payload');
  switch (value.kind) {
    case 'login':
      if (typeof value.signedIn !== 'boolean' || !optionalString(value.account)) {
        throw new TypeError('Invalid login auth payload');
      }
      return {kind: 'login', signedIn: value.signedIn, account: value.account};
    case 'apiKey':
      if (!optionalString(value.configuredVia) || typeof value.instructions !== 'string') {
        throw new TypeError('Invalid API key auth payload');
      }
      return {kind: 'apiKey', configuredVia: value.configuredVia, instructions: value.instructions};
    case 'unavailable':
      if (typeof value.reason !== 'string') throw new TypeError('Invalid unavailable auth payload');
      return {kind: 'unavailable', reason: value.reason};
    default:
      throw new TypeError('Invalid account auth kind');
  }
}

export function parseAccountProviders(json: string): AccountProviderEntry[] {
  const parsed: unknown = JSON.parse(json);
  if (!Array.isArray(parsed)) throw new TypeError('Invalid account providers payload');
  return parsed.map((entry, index) => {
    if (!isPlainRecord(entry) || typeof entry.name !== 'string' ||
        typeof entry.harnessName !== 'string' || !isRemovalKind(entry.removal)) {
      throw new TypeError(`Invalid account provider at index ${index}`);
    }
    return {
      key: parseAccountProviderKey(entry.key),
      name: entry.name,
      harnessName: entry.harnessName,
      removal: entry.removal,
      auth: parseAuth(entry.auth),
    };
  });
}

function isLoginPhase(value: unknown): value is AccountLoginPhase {
  return value === 'starting' || value === 'browser' || value === 'succeeded' ||
    value === 'failed' || value === 'cancelled';
}

function parseLoginPrompt(value: unknown): AccountLoginPrompt | null {
  if (value === null) return null;
  if (!isPlainRecord(value) || typeof value.message !== 'string' || !optionalString(value.placeholder)) {
    throw new TypeError('Invalid login prompt payload');
  }
  return {message: value.message, placeholder: value.placeholder};
}

export function parseNativeLoginState(json: string): NativeAccountLoginState {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed) || !isLoginPhase(parsed.phase) ||
      typeof parsed.seq !== 'number' || !Number.isInteger(parsed.seq) || parsed.seq < 0 ||
      !optionalString(parsed.url) || !optionalString(parsed.copyUrl) ||
      (parsed.urlSeq !== null && (typeof parsed.urlSeq !== 'number' || !Number.isInteger(parsed.urlSeq) || parsed.urlSeq < 0)) ||
      typeof parsed.autoOpen !== 'boolean' ||
      !optionalString(parsed.instructions) || !optionalString(parsed.progress) ||
      !optionalString(parsed.account) || !optionalString(parsed.error)) {
    throw new TypeError('Invalid native account login state');
  }
  return {
    sessionId: parseAccountToken(parsed.sessionId, 'login session ID'),
    seq: parsed.seq,
    phase: parsed.phase,
    url: parsed.url && isSafeHttpUrl(parsed.url) ? parsed.url : null,
    copyUrl: parsed.copyUrl && isSafeHttpUrl(parsed.copyUrl) ? parsed.copyUrl : null,
    urlSeq: parsed.urlSeq,
    autoOpen: parsed.autoOpen,
    instructions: parsed.instructions,
    progress: parsed.progress,
    prompt: parseLoginPrompt(parsed.prompt),
    account: parsed.account,
    error: parsed.error,
  };
}

export function parseAccountCredentials(json: string): AccountCredential[] {
  const parsed: unknown = JSON.parse(json);
  if (!Array.isArray(parsed)) throw new TypeError('Invalid account credentials payload');
  return parsed.map((item, index) => {
    if (!isPlainRecord(item) || typeof item.label !== 'string' ||
        typeof item.detail !== 'string' || typeof item.active !== 'boolean') {
      throw new TypeError(`Invalid account credential at index ${index}`);
    }
    return {
      ticket: parseAccountToken(item.ticket, 'sign-out ticket'),
      label: item.label,
      detail: item.detail,
      active: item.active,
    };
  });
}

export function parseAccountSignOutResult(json: string): AccountSignOutResult {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed) || !optionalString(parsed.remainingSource)) {
    throw new TypeError('Invalid account sign-out result');
  }
  return {remainingSource: parsed.remainingSource};
}
