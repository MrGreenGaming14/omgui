import {
  type AccountProviderEntry, providerFields, type NativeAccountLoginState, loginFields, type AccountCredential,
  credentialFields, type AccountSignOutResult,
} from './api';
import {project, plainRecord, stringOrNull} from '../../../app/shared/validation';

export const ACCOUNTS_MAX_WAIT_MS = 30_000;
export const ACCOUNTS_POLL_WAIT_MS = 15_000;

export function parseAccountProviders(json: string): AccountProviderEntry[] {
  const parsed: unknown = JSON.parse(json);
  if (!Array.isArray(parsed)) throw new TypeError('Invalid account providers payload');
  return parsed.map((entry, index) => project(providerFields, entry, `account provider at index ${index}`));
}

export function parseNativeLoginState(json: string): NativeAccountLoginState {
  return project(loginFields, JSON.parse(json), 'native account login state');
}

export function parseAccountCredentials(json: string): AccountCredential[] {
  const parsed: unknown = JSON.parse(json);
  if (!Array.isArray(parsed)) throw new TypeError('Invalid account credentials payload');
  return parsed.map((item, index) => project(credentialFields, item, `account credential at index ${index}`));
}

export function parseAccountSignOutResult(json: string): AccountSignOutResult {
  const label = 'account sign-out result';
  const result = plainRecord(JSON.parse(json), label);
  return {remainingSource: stringOrNull(result.remainingSource, label)};
}
