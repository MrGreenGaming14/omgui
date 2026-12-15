import type {HarnessChoice} from '../shared/api';

export interface DraftScope {
  harness: string;
  project: string | null;
  workspaceRevision: number | undefined;
}

export function harnessIsReady(row: HarnessChoice | undefined): boolean {
  return Boolean(row && row.deferred !== true && row.unavailableReason === null);
}

// Keep an explicit choice selected even while deferred or unavailable, so a
// failed probe cannot silently switch the draft to another harness.
export function draftHarness(harnesses: readonly HarnessChoice[] | null | undefined, preferred: string): string {
  if (!harnesses) return '';
  const preferredRow = preferred ? harnesses.find(row => row.id === preferred) : undefined;
  if (preferredRow) return preferredRow.id;
  return harnesses.find(row => harnessIsReady(row))?.id ?? '';
}

export interface DraftHarnessCheck {
  id: string;
  status: 'checking' | 'failed';
  message?: string;
}

export interface DraftReadinessInput {
  harness: string;
  harnesses: readonly HarnessChoice[] | null;
  loadFailed: boolean;
  starting: boolean;
  modelReady: boolean;
  harnessCheck?: DraftHarnessCheck;
}

export interface DraftReadiness {
  cliReady: boolean;
  ready: boolean;
  block?: string;
}

export function draftLaunchReadiness({harness, harnesses, loadFailed, starting, modelReady, harnessCheck}: DraftReadinessInput): DraftReadiness {
  const row = harness ? harnesses?.find(entry => entry.id === harness) : undefined;
  const check = harnessCheck?.id === harness ? harnessCheck : undefined;
  const checking = check?.status === 'checking';
  const failed = check?.status === 'failed';
  const cliReady = Boolean(harness && !starting && !loadFailed && harnessIsReady(row) && !checking && !failed);
  const ready = cliReady && (harness !== 'omp' || modelReady);
  if (ready) return {cliReady, ready};
  let block: string;
  if (starting) block = 'A session is already starting.';
  else if (loadFailed) block = 'Could not load harnesses. Retry loading them before sending.';
  else if (!harnesses) block = 'Harnesses are still loading. Try again when they are ready.';
  else if (!harness) {
    block = harnesses.some(entry => entry.deferred === true && entry.unavailableReason === null)
      ? 'Choose a harness and check its availability before starting.'
      : 'No harness is available to start a session.';
  } else if (checking) block = `Checking ${harness} availability. Wait for it to finish before starting.`;
  else if (failed) {
    block = `Could not check ${harness} availability.${check?.message ? ` ${check.message}` : ''} Select ${harness} again to retry.`;
  } else if (row?.deferred === true) {
    block = `${harness} availability has not been checked. Select ${harness} to check it before starting.`;
  } else if (!harnessIsReady(row)) {
    block = `${harness} is unavailable. Choose an available harness or check Harness recovery.`;
  } else {
    block = 'OMP model choices are not ready. Wait for the catalog to load, choose a model or role, or select Retry session controls, then try again.';
  }
  return {cliReady, ready: false, block};
}

export interface HarnessProbeUpdate {
  harnesses: HarnessChoice[] | null;
  harnessCheck?: DraftHarnessCheck;
}

// An explicit probe is resolved only by a concrete, non-deferred row. Keep the
// old list when the probe fails or stays deferred so it cannot look ready.
export function applyHarnessProbe(
  harnesses: HarnessChoice[] | null,
  id: string,
  rows: readonly HarnessChoice[] | null,
  failure?: string,
): HarnessProbeUpdate {
  const probed = rows?.find(row => row.id === id);
  if (!probed || probed.deferred === true) {
    const message = failure ?? (probed ? 'The host did not check this harness.' : 'The host did not return an availability result.');
    return {harnesses, harnessCheck: {id, status: 'failed', message}};
  }
  const same = harnesses?.some(row => row.id === id
    && row.unavailableReason === probed.unavailableReason && row.deferred === probed.deferred);
  return {
    harnesses: same ? harnesses : harnesses ? harnesses.map(row => row.id === id ? probed : row) : [probed],
    harnessCheck: undefined,
  };
}

export interface DraftModelReady {
  scope: DraftScope;
  ready: boolean;
}

export function draftModelReady(state: DraftModelReady | undefined, scope: DraftScope): boolean {
  return state?.scope === scope && state.ready;
}

export function recordDraftModelReady(
  state: DraftModelReady | undefined,
  currentScope: DraftScope,
  scope: DraftScope,
  ready: boolean,
): DraftModelReady | undefined {
  if (scope !== currentScope) return state;
  if (state?.scope === scope && state.ready === ready) return state;
  return {scope, ready};
}
