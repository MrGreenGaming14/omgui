import {requestsFor} from './request';
import {exactRecord, hexToken, int, isInt, isPlainRecord, nonBlankInput, nullableString} from './validation';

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

const request = requestsFor<AccountsApi>();

function isAccountKeyPart(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= 128 &&
    !value.startsWith('.') && !/[^A-Za-z0-9._-]/.test(value);
}

export function parseAccountProviderKey(value: unknown): AccountProviderKey {
  const key = exactRecord(value, ['harness', 'provider'], 'Invalid account provider key');
  if (!isAccountKeyPart(key.harness) || !isAccountKeyPart(key.provider)) {
    throw new TypeError('Invalid account provider key');
  }
  return {harness: key.harness, provider: key.provider};
}

export function parseAccountToken(value: unknown, label = 'account session ID'): string {
  return hexToken(value, label);
}

function loginSession([id]: readonly unknown[]): [string] {
  return [parseAccountToken(id, 'login session ID')];
}

export const accountsRequests = {
  accountsList: request('accountsList', 0, (): [] => []),
  accountsLogin: request('accountsLogin', 1, ([key]): [AccountProviderKey] => [parseAccountProviderKey(key)]),
  accountsLoginUpdates: request('accountsLoginUpdates', 3, ([sessionId, knownSeq, waitMs]): [string, number | null, number] => [
    parseAccountToken(sessionId, 'login session ID'),
    knownSeq === null ? null : int(knownSeq, 0, 0xffff_ffff, 'account login sequence'),
    int(waitMs, 0, ACCOUNTS_MAX_WAIT_MS, 'account login wait timeout'),
  ]),
  accountsLoginInput: request('accountsLoginInput', 2, ([sessionId, text]): [string, string] => [
    parseAccountToken(sessionId, 'login session ID'),
    nonBlankInput(text, ACCOUNTS_MAX_INPUT_LENGTH, 'account login input'),
  ]),
  accountsLoginCancel: request('accountsLoginCancel', 1, loginSession),
  accountsLoginOpenUrl: request('accountsLoginOpenUrl', 1, loginSession),
  accountsLoginCopyUrl: request('accountsLoginCopyUrl', 1, loginSession),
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

function isRemovalKind(value: unknown): value is AccountRemovalKind {
  return value === 'listed' || value === 'command' || value === 'unsupported';
}

function parseAuth(value: unknown): AccountAuth {
  if (!isPlainRecord(value)) throw new TypeError('Invalid account auth payload');
  switch (value.kind) {
    case 'login':
      if (typeof value.signedIn !== 'boolean' || !nullableString(value.account)) {
        throw new TypeError('Invalid login auth payload');
      }
      return {kind: 'login', signedIn: value.signedIn, account: value.account};
    case 'apiKey':
      if (!nullableString(value.configuredVia) || typeof value.instructions !== 'string') {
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
  if (!isPlainRecord(value) || typeof value.message !== 'string' || !nullableString(value.placeholder)) {
    throw new TypeError('Invalid login prompt payload');
  }
  return {message: value.message, placeholder: value.placeholder};
}

export function parseNativeLoginState(json: string): NativeAccountLoginState {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed) || !isLoginPhase(parsed.phase) ||
      !isInt(parsed.seq) || !nullableString(parsed.url) || !nullableString(parsed.copyUrl) ||
      (parsed.urlSeq !== null && !isInt(parsed.urlSeq)) ||
      typeof parsed.autoOpen !== 'boolean' ||
      !nullableString(parsed.instructions) || !nullableString(parsed.progress) ||
      !nullableString(parsed.account) || !nullableString(parsed.error)) {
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
  if (!isPlainRecord(parsed) || !nullableString(parsed.remainingSource)) {
    throw new TypeError('Invalid account sign-out result');
  }
  return {remainingSource: parsed.remainingSource};
}
