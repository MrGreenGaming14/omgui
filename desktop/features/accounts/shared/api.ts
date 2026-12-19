import {type Decoded, exactRecord, hexToken, plainRecord, flag, stringOrNull, text, oneOf, int, project} from '../../../app/shared/validation';

const ACCOUNTS_MAX_URL_LENGTH = 8_192;

export interface AccountProviderKey {
  harness: string;
  provider: string;
}

export type AccountProviderEntry = Decoded<typeof providerFields>;
type AccountAuth =
  | {kind: 'login'; signedIn: boolean; account: string | null}
  | {kind: 'apiKey'; configuredVia: string | null; instructions: string}
  | {kind: 'unavailable'; reason: string};

export type NativeAccountLoginState = Decoded<typeof loginFields>;
type AccountLoginPhase = NativeAccountLoginState['phase'];
export type AccountLoginPrompt = Decoded<typeof promptFields>;
export type AccountCredential = Decoded<typeof credentialFields>;

export interface AccountSignOutResult {
  remainingSource: string | null;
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

function parseAuth(value: unknown): AccountAuth {
  const auth = plainRecord(value, 'account auth payload');
  switch (auth.kind) {
    case 'login':
      return {
        kind: 'login',
        signedIn: flag(auth.signedIn, 'login auth payload'),
        account: stringOrNull(auth.account, 'login auth payload'),
      };
    case 'apiKey':
      return {
        kind: 'apiKey',
        configuredVia: stringOrNull(auth.configuredVia, 'API key auth payload'),
        instructions: text(auth.instructions, 'API key auth payload', Infinity),
      };
    case 'unavailable':
      return {kind: 'unavailable', reason: text(auth.reason, 'unavailable auth payload', Infinity)};
    default:
      throw new TypeError('Invalid account auth kind');
  }
}

export const providerFields = {
  key: parseAccountProviderKey,
  name: textField,
  harnessName: textField,
  removal: oneOf('listed', 'command', 'unsupported'),
  auth: parseAuth,
};

function textField(value: unknown, label: string) {
  return text(value, label, Infinity);
}

const promptFields = {
  message: textField,
  placeholder: stringOrNull,
};

function loginUrl(value: unknown) {
  const url = stringOrNull(value, 'native account login state');
  return isSafeHttpUrl(url) ? url : null;
}

export const loginFields = {
  sessionId: (value: unknown) => parseAccountToken(value, 'login session ID'),
  seq: (value: unknown, label: string) => int(value, 0, Infinity, label),
  phase: oneOf('starting', 'browser', 'succeeded', 'failed', 'cancelled'),
  url: loginUrl,
  copyUrl: loginUrl,
  urlSeq: (value: unknown, label: string) => value === null ? null : int(value, 0, Infinity, label),
  autoOpen: flag,
  instructions: stringOrNull,
  progress: stringOrNull,
  prompt: (value: unknown) => value === null ? null : project(promptFields, value, 'login prompt payload'),
  account: stringOrNull,
  error: stringOrNull,
};

export const credentialFields = {
  ticket: (value: unknown) => parseAccountToken(value, 'sign-out ticket'),
  label: textField,
  detail: textField,
  active: flag,
};
