import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {AccountLoginState, AccountProviderEntry} from '../shared/accounts';
import {
  applyCredentialsResult, applyLoginUpdate, applySignOutResult, beginRemoveCredential,
  beginSignOut, createAccountsState, groupProviders, markLoginCancelled, providerKeyId,
  providerPresentation, reconcileProviders, removalActionLabel, signInActionLabel, startLoginState,
} from './accountsModel';

const ompAnthropic: AccountProviderEntry = {
  key: {harness: 'omp', provider: 'anthropic'},
  name: 'Anthropic',
  harnessName: 'omp',
  removal: 'listed',
  auth: {kind: 'login', signedIn: true, account: null},
};

const claudeEntry: AccountProviderEntry = {
  key: {harness: 'claude-code', provider: 'claude-code'},
  name: 'Claude Code',
  harnessName: 'Claude Code',
  removal: 'command',
  auth: {kind: 'login', signedIn: true, account: 'Alice'},
};

const apiKeyEntry: AccountProviderEntry = {
  key: {harness: 'omp', provider: 'openai'},
  name: 'openai',
  harnessName: 'omp API keys',
  removal: 'unsupported',
  auth: {kind: 'apiKey', configuredVia: null, instructions: 'Set OPENAI_API_KEY'},
};

const loginBase: AccountLoginState = {
  sessionId: '0123456789abcdef0123456789abcdef',
  seq: 1,
  phase: 'starting',
  displayUrl: null,
  hasCopyUrl: false,
  instructions: null,
  progress: null,
  prompt: null,
  account: null,
  error: null,
};

test('groups providers in harness order and computes status and action labels', () => {
  const groups = groupProviders([ompAnthropic, apiKeyEntry, claudeEntry]);
  assert.deepEqual(groups.map(g => g.harnessName), ['omp', 'omp API keys', 'Claude Code']);
  assert.deepEqual(providerPresentation(ompAnthropic), {
    active: true, statusLabel: 'Signed in', detail: null,
  });
  assert.deepEqual(providerPresentation(claudeEntry), {
    active: true, statusLabel: 'Signed in as Alice', detail: null,
  });
  assert.deepEqual(providerPresentation(apiKeyEntry), {
    active: false, statusLabel: 'Not configured', detail: 'Set OPENAI_API_KEY',
  });
  assert.equal(removalActionLabel(ompAnthropic), 'Check for stored sign-ins');
  assert.equal(removalActionLabel(claudeEntry), 'Review sign out');
  assert.equal(removalActionLabel(apiKeyEntry), null);
});

test('login updates track phase, cancellation, and optimistic signed-in status', () => {
  const key = ompAnthropic.key;
  const id = providerKeyId(key);
  const signedOut: AccountProviderEntry = {...ompAnthropic, auth: {kind: 'login', signedIn: false, account: null}};
  let state = createAccountsState([signedOut]);
  assert.equal(signInActionLabel(signedOut, undefined), 'Sign in');

  state = startLoginState(state, key, loginBase);
  assert.equal(signInActionLabel(signedOut, state.logins[id]), null);

  state = applyLoginUpdate(state, key, {...loginBase, seq: 2, phase: 'browser', displayUrl: 'https://auth.example'});
  assert.equal(state.logins[id].phase, 'browser');

  // Local cancellation ignores late non-cancelled updates for the same session.
  state = markLoginCancelled(state, key);
  assert.equal(signInActionLabel(signedOut, state.logins[id]), 'Sign in');
  state = applyLoginUpdate(state, key, {...loginBase, seq: 3, phase: 'succeeded', account: 'Alice'});
  assert.equal(state.logins[id].phase, 'cancelled');

  // A new login session succeeding updates the provider row optimistically.
  const nextLogin: AccountLoginState = {...loginBase, sessionId: 'fedcba9876543210fedcba9876543210', seq: 1};
  state = startLoginState(state, key, nextLogin);
  state = applyLoginUpdate(state, key, {...nextLogin, seq: 2, phase: 'succeeded', account: 'Alice'});
  assert.equal(signInActionLabel(state.providers[0], state.logins[id]), 'Sign in again');
  assert.deepEqual(state.providers[0].auth, {kind: 'login', signedIn: true, account: 'Alice'});
});

test('replacing provider identity invalidates pending sign-out confirmation and ignores stale replies', () => {
  const key = claudeEntry.key;
  const id = providerKeyId(key);
  let state = createAccountsState([claudeEntry]);

  const started = beginSignOut(state, key)!;
  state = started.state;
  state = applyCredentialsResult(state, key, started.request, {
    ok: true,
    credentials: [{ticket: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', label: 'Alice', detail: 'CLI', active: true}],
  });
  assert.equal(state.signOuts[id]?.phase, 'confirm');

  // Identity unchanged -> confirmation stays open.
  state = reconcileProviders(state, [claudeEntry]);
  assert.equal(state.signOuts[id]?.phase, 'confirm');

  // Identity changed -> confirmation is invalidated.
  state = reconcileProviders(state, [{...claudeEntry, auth: {kind: 'login', signedIn: true, account: 'Bob'}}]);
  assert.equal(state.signOuts[id], undefined);
  assert.equal(beginRemoveCredential(state, key, started.request, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'), null);

  // Residual auth warning survives provider reload while removing.
  const second = beginSignOut(state, key)!;
  state = second.state;
  state = applyCredentialsResult(state, key, second.request, {
    ok: true,
    credentials: [{ticket: 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', label: 'Bob', detail: 'CLI', active: true}],
  });
  state = beginRemoveCredential(state, key, second.request, 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb')!;
  state = reconcileProviders(state, [{...claudeEntry, auth: {kind: 'login', signedIn: false, account: null}}]);
  assert.equal(state.signOuts[id]?.phase, 'removing');

  // Stale request result is ignored; matching request completes with warning.
  state = applySignOutResult(state, key, started.request, {ok: true, remainingSource: null});
  assert.equal(state.signOuts[id]?.phase, 'removing');
  state = applySignOutResult(state, key, second.request, {ok: true, remainingSource: 'ANTHROPIC_API_KEY'});
  assert.deepEqual(state.signOuts[id], {
    phase: 'done',
    message: 'Sign in removed; still signed in through ANTHROPIC_API_KEY',
    tone: 'warn',
  });
});
