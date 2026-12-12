import type {
  AccountAuth, AccountCredential, AccountLoginState, AccountProviderEntry, AccountProviderKey,
} from '../shared/accounts';

export type AccountTone = 'ok' | 'warn' | 'danger' | 'muted';

export type AccountSignOutState =
  | {phase: 'reading'; request: number}
  | {phase: 'confirm'; request: number; credentials: AccountCredential[]}
  | {phase: 'removing'; request: number}
  | {phase: 'done'; message: string; tone: AccountTone};

export interface AccountsState {
  providers: AccountProviderEntry[];
  logins: Record<string, AccountLoginState>;
  signOuts: Record<string, AccountSignOutState>;
  nextRequest: number;
}

export interface AccountProviderGroup {
  harnessName: string;
  entries: AccountProviderEntry[];
}

export function createAccountsState(providers: AccountProviderEntry[] = []): AccountsState {
  return {providers, logins: {}, signOuts: {}, nextRequest: 0};
}

export function providerKeyId(key: AccountProviderKey): string {
  return `${key.harness}\0${key.provider}`;
}

export function removalActionLabel(entry: AccountProviderEntry): string | null {
  if (entry.auth.kind !== 'login' || !entry.auth.signedIn) return null;
  switch (entry.removal) {
    case 'listed': return 'Check for stored sign-ins';
    case 'command': return 'Review sign out';
    case 'unsupported': return null;
  }
}

export function isLoginRunning(login: AccountLoginState | undefined): boolean {
  return login !== undefined && (login.phase === 'starting' || login.phase === 'browser');
}

export function isSignOutOpen(signOut: AccountSignOutState | undefined): boolean {
  return signOut !== undefined && signOut.phase !== 'done';
}

export function signInActionLabel(
  entry: AccountProviderEntry,
  login: AccountLoginState | undefined,
): string | null {
  if (entry.auth.kind !== 'login') return null;
  const idle = !login || login.phase === 'cancelled';
  if (login?.phase === 'failed') return 'Retry';
  if (login?.phase === 'succeeded') return 'Sign in again';
  if (entry.auth.signedIn && idle) return 'Sign in again';
  if (idle) return 'Sign in';
  return null;
}

export function providerPresentation(entry: AccountProviderEntry): {
  active: boolean;
  statusLabel: string;
  detail: string | null;
} {
  const {auth} = entry;
  switch (auth.kind) {
    case 'login':
      return {
        active: auth.signedIn,
        statusLabel: auth.account
          ? `Signed in as ${auth.account}`
          : auth.signedIn ? 'Signed in' : 'Not signed in',
        detail: null,
      };
    case 'apiKey':
      return {
        active: auth.configuredVia !== null,
        statusLabel: auth.configuredVia ? `Configured via ${auth.configuredVia}` : 'Not configured',
        detail: auth.instructions,
      };
    case 'unavailable':
      return {
        active: false,
        statusLabel: 'Unavailable',
        detail: auth.reason,
      };
  }
}

export function groupProviders(entries: readonly AccountProviderEntry[]): AccountProviderGroup[] {
  const groups: AccountProviderGroup[] = [];
  const indexByHarness = new Map<string, number>();
  for (const entry of entries) {
    const existing = indexByHarness.get(entry.harnessName);
    if (existing !== undefined) {
      groups[existing].entries.push(entry);
    } else {
      indexByHarness.set(entry.harnessName, groups.length);
      groups.push({harnessName: entry.harnessName, entries: [entry]});
    }
  }
  return groups;
}

function sameAuth(a: AccountAuth, b: AccountAuth): boolean {
  if (a.kind !== b.kind) return false;
  switch (a.kind) {
    case 'login':
      return b.kind === 'login' && a.signedIn === b.signedIn && a.account === b.account;
    case 'apiKey':
      return b.kind === 'apiKey' && a.configuredVia === b.configuredVia && a.instructions === b.instructions;
    case 'unavailable':
      return b.kind === 'unavailable' && a.reason === b.reason;
  }
}

export function reconcileProviders(
  state: AccountsState,
  nextProviders: AccountProviderEntry[],
): AccountsState {
  const nextById = new Map(nextProviders.map(entry => [providerKeyId(entry.key), entry]));
  const oldById = new Map(state.providers.map(entry => [providerKeyId(entry.key), entry]));

  const logins: Record<string, AccountLoginState> = {};
  for (const [id, login] of Object.entries(state.logins)) {
    if (nextById.has(id)) logins[id] = login;
  }

  const signOuts: Record<string, AccountSignOutState> = {};
  for (const [id, flow] of Object.entries(state.signOuts)) {
    if (flow.phase === 'removing') {
      signOuts[id] = flow;
      continue;
    }
    if (flow.phase === 'done') {
      if (nextById.has(id)) signOuts[id] = flow;
      continue;
    }
    const oldEntry = oldById.get(id);
    const nextEntry = nextById.get(id);
    if (oldEntry && nextEntry && sameAuth(oldEntry.auth, nextEntry.auth) &&
        oldEntry.removal === nextEntry.removal && removalActionLabel(nextEntry) !== null) {
      signOuts[id] = flow;
    }
  }

  return {...state, providers: nextProviders, logins, signOuts};
}

export function startLoginState(
  state: AccountsState,
  key: AccountProviderKey,
  login: AccountLoginState,
): AccountsState {
  const id = providerKeyId(key);
  const signOuts = {...state.signOuts};
  delete signOuts[id];
  return {...state, logins: {...state.logins, [id]: login}, signOuts};
}

export function applyLoginUpdate(
  state: AccountsState,
  key: AccountProviderKey,
  next: AccountLoginState,
): AccountsState {
  const id = providerKeyId(key);
  const existing = state.logins[id];
  if (existing && existing.sessionId === next.sessionId) {
    if (next.seq < existing.seq) return state;
    if (existing.phase === 'cancelled' && next.phase !== 'cancelled') return state;
  }
  const logins = {...state.logins, [id]: next};
  if (next.phase !== 'succeeded') {
    return {...state, logins};
  }
  const providers = state.providers.map(entry => (
    providerKeyId(entry.key) === id && entry.auth.kind === 'login'
      ? {...entry, auth: {kind: 'login' as const, signedIn: true, account: next.account}}
      : entry
  ));
  return {...state, providers, logins};
}

export function markLoginCancelled(state: AccountsState, key: AccountProviderKey): AccountsState {
  const id = providerKeyId(key);
  const existing = state.logins[id];
  if (!isLoginRunning(existing)) return state;
  return {
    ...state,
    logins: {
      ...state.logins,
      [id]: {...existing, phase: 'cancelled', prompt: null},
    },
  };
}

export function beginSignOut(
  state: AccountsState,
  key: AccountProviderKey,
  explicitRequest?: number,
): {state: AccountsState; request: number} | null {
  const id = providerKeyId(key);
  const entry = state.providers.find(item => providerKeyId(item.key) === id);
  if (!entry || removalActionLabel(entry) === null ||
      isLoginRunning(state.logins[id]) || isSignOutOpen(state.signOuts[id])) {
    return null;
  }
  const request = explicitRequest ?? state.nextRequest + 1;
  const logins = {...state.logins};
  delete logins[id];
  return {
    request,
    state: {
      ...state,
      nextRequest: Math.max(state.nextRequest, request),
      logins,
      signOuts: {...state.signOuts, [id]: {phase: 'reading', request}},
    },
  };
}

export function applyCredentialsResult(
  state: AccountsState,
  key: AccountProviderKey,
  request: number,
  result: {ok: true; credentials: AccountCredential[]} | {ok: false; error: string},
): AccountsState {
  const id = providerKeyId(key);
  const current = state.signOuts[id];
  if (!current || current.phase !== 'reading' || current.request !== request) return state;
  const nextFlow: AccountSignOutState = !result.ok
    ? {phase: 'done', message: `Can't read the stored sign ins: ${result.error}`, tone: 'danger'}
    : result.credentials.length === 0
      ? {phase: 'done', message: 'No stored sign in to remove', tone: 'muted'}
      : {phase: 'confirm', request, credentials: result.credentials};
  return {...state, signOuts: {...state.signOuts, [id]: nextFlow}};
}

export function beginRemoveCredential(
  state: AccountsState,
  key: AccountProviderKey,
  request: number,
  ticket: string,
): AccountsState | null {
  const id = providerKeyId(key);
  const current = state.signOuts[id];
  if (!current || current.phase !== 'confirm' || current.request !== request ||
      !current.credentials.some(credential => credential.ticket === ticket)) {
    return null;
  }
  return {...state, signOuts: {...state.signOuts, [id]: {phase: 'removing', request}}};
}

export function applySignOutResult(
  state: AccountsState,
  key: AccountProviderKey,
  request: number,
  result: {ok: true; remainingSource: string | null} | {ok: false; error: string},
): AccountsState {
  const id = providerKeyId(key);
  const current = state.signOuts[id];
  if (!current || current.phase !== 'removing' || current.request !== request) return state;
  const nextFlow: AccountSignOutState = !result.ok
    ? {phase: 'done', message: `Sign out failed: ${result.error}`, tone: 'danger'}
    : result.remainingSource === null
      ? {phase: 'done', message: 'Sign in removed', tone: 'ok'}
      : {phase: 'done', message: `Sign in removed; still signed in through ${result.remainingSource}`, tone: 'warn'};
  return {...state, signOuts: {...state.signOuts, [id]: nextFlow}};
}

export function cancelSignOut(state: AccountsState, key: AccountProviderKey): AccountsState {
  const id = providerKeyId(key);
  const current = state.signOuts[id];
  if (!current || (current.phase !== 'reading' && current.phase !== 'confirm')) return state;
  const signOuts = {...state.signOuts};
  delete signOuts[id];
  return {...state, signOuts};
}

export function dismissProviderFlow(state: AccountsState, key: AccountProviderKey): AccountsState {
  const id = providerKeyId(key);
  const logins = {...state.logins};
  const signOuts = {...state.signOuts};
  if (logins[id] && !isLoginRunning(logins[id])) delete logins[id];
  if (signOuts[id] && !isSignOutOpen(signOuts[id])) delete signOuts[id];
  return {...state, logins, signOuts};
}
