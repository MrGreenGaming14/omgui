import {requestsFor} from '../../../app/shared/request';
import {type AccountsApi, parseAccountToken, type AccountProviderKey, parseAccountProviderKey} from './api';
import {int, nonBlankInput, text} from '../../../app/shared/validation';
import {ACCOUNTS_MAX_WAIT_MS} from './accounts';

const ACCOUNTS_MAX_INPUT_LENGTH = 16_384;

const request = requestsFor<AccountsApi>({
  activation: {
    accountsLoginOpenUrl: 'Opening a sign-in link in your browser requires a user gesture.',
    accountsLoginCopyUrl: 'Copying a sign-in link requires a user gesture.',
    accountsSignOut: 'Signing out requires a user gesture.',
  },
});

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
