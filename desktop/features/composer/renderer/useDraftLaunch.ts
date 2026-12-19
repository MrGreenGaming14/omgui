import {client} from './client';
import type {SessionLaunchChoices} from '../../sessions/shared/api';
import {useCallback, useEffect, useMemo, useRef, useState, type RefObject} from 'react';
import type {HarnessChoice, SessionRow} from '../../../app/shared/api';
import {
  applyHarnessProbe, draftHarness, draftLaunchReadiness, draftModelReady, recordDraftModelReady,
  type DraftHarnessCheck, type DraftModelReady, type DraftScope,
} from './draftLaunch';
import type {DraftStore} from './draftStore';
import {outgoingMessage} from './outgoing';
import {hasDraftContent} from './promptDraft';
import {explain, type createSessionOperations} from './sessionOperations';

type Choices = SessionLaunchChoices | undefined;

export function useDraftLaunch({newProject, projectsRevision, historyLoading, drafts, operations, navigation,
  didSelectInitial, select, setCreated, focusEditor, invalidateHistory, projectRepaired, sessionLaunchChoices, clearSessionLaunchChoices}: {
  newProject?: string;
  projectsRevision: number;
  historyLoading: boolean;
  drafts: DraftStore;
  operations: ReturnType<typeof createSessionOperations>;
  navigation: RefObject<number>;
  didSelectInitial: RefObject<boolean>;
  select(session: string): void;
  setCreated(row: SessionRow): void;
  focusEditor(): void;
  invalidateHistory(): void;
  projectRepaired(project: string | undefined, folder: string, stillHere: boolean): void;
  sessionLaunchChoices(harness: string, project?: string): Choices;
  clearSessionLaunchChoices(harness: string, choices: Choices, project?: string): void;
}) {
  const {launch, send} = operations;
  const launching = useRef(false);
  const [harnesses, setHarnesses] = useState<HarnessChoice[] | null>(null);
  const [preferredHarness, setHarness] = useState('');
  const [loadFailed, setLoadFailed] = useState(false);
  const [harnessRequest, requestHarnesses] = useState(0);
  const harnessLoadRequest = useRef(-1);
  const harnessCheckRequest = useRef(0);
  const [harnessCheck, setHarnessCheck] = useState<DraftHarnessCheck>();
  const [starting, setStarting] = useState(false);
  const harness = draftHarness(harnesses, preferredHarness);
  const harnessRef = useRef(harness);
  harnessRef.current = harness;
  const preferredHarnessRef = useRef(preferredHarness);
  preferredHarnessRef.current = preferredHarness;
  const harnessesRef = useRef(harnesses);
  harnessesRef.current = harnesses;
  const draftScope = useMemo<DraftScope>(() => ({
    harness,
    project: newProject ?? null,
    workspaceRevision: newProject ? projectsRevision : undefined,
  }), [harness, newProject, projectsRevision]);
  const draftScopeRef = useRef(draftScope);
  draftScopeRef.current = draftScope;
  const [draftModelState, setDraftModelState] = useState<DraftModelReady>();
  const modelReady = draftModelReady(draftModelState, draftScope);
  const onModelReady = useCallback((ready: boolean) => {
    setDraftModelState(current => recordDraftModelReady(current, draftScopeRef.current, draftScope, ready));
  }, [draftScope]);
  const readiness = useMemo(() => draftLaunchReadiness({
    harness, harnesses, loadFailed, starting, modelReady, harnessCheck,
  }), [harness, harnesses, loadFailed, starting, modelReady, harnessCheck]);
  const readinessRef = useRef(readiness);
  readinessRef.current = readiness;

  useEffect(() => {
    const reload = () => {
      harnessCheckRequest.current++;
      setHarnessCheck(undefined);
      setHarness('');
      requestHarnesses(value => value + 1);
    };
    return client().onHarnessesChanged(reload);
  }, []);

  useEffect(() => {
    if (historyLoading || harnessLoadRequest.current === harnessRequest) return;
    harnessLoadRequest.current = harnessRequest;
    harnessCheckRequest.current++;
    const probe = (preferredHarnessRef.current || harnessRef.current) === 'omp2' ? 'omp2' : undefined;
    setHarnessCheck(probe ? {id: probe, status: 'checking'} : undefined);
    setHarnesses(null);
    setLoadFailed(false);
    const probeRequest = probe ? client().harnesses(probe).then(
      rows => ({rows}),
      error => ({error: error instanceof Error ? error.message : String(error)}),
    ) : Promise.resolve(undefined);
    Promise.all([client().harnesses(), probeRequest]).then(([available, probed]) => {
      if (harnessLoadRequest.current !== harnessRequest) return;
      if (!probe || !probed) {
        setHarnesses(available);
        setHarnessCheck(undefined);
        return;
      }
      if ('error' in probed) {
        setHarnesses(available);
        setHarnessCheck({id: probe, status: 'failed', message: probed.error});
        return;
      }
      const update = applyHarnessProbe(available, probe, probed.rows);
      setHarnesses(update.harnesses);
      setHarnessCheck(update.harnessCheck);
    }, () => {
      if (harnessLoadRequest.current !== harnessRequest) return;
      setHarnesses(null);
      setHarnessCheck(undefined);
      setLoadFailed(true);
    });
  }, [historyLoading, harnessRequest]);

  const probeHarness = useCallback((choice: string) => {
    const request = ++harnessCheckRequest.current;
    setHarnessCheck({id: choice, status: 'checking'});
    client().harnesses(choice === 'omp2' ? 'omp2' : undefined).then(rows => {
      if (request !== harnessCheckRequest.current) return;
      const update = applyHarnessProbe(harnessesRef.current, choice, rows);
      harnessesRef.current = update.harnesses;
      setHarnesses(update.harnesses);
      setHarnessCheck(update.harnessCheck);
    }, error => {
      if (request !== harnessCheckRequest.current) return;
      setHarnessCheck({id: choice, status: 'failed', message: error instanceof Error ? error.message : String(error)});
    });
  }, []);
  const chooseHarness = useCallback((choice: string) => {
    didSelectInitial.current = true;
    setHarness(choice);
    const row = harnesses?.find(entry => entry.id === choice);
    if (row?.deferred !== true) {
      if (harnessCheck && harnessCheck.id !== choice) {
        harnessCheckRequest.current++;
        setHarnessCheck(undefined);
      }
      return;
    }
    if (harnessCheck?.id === choice && harnessCheck.status === 'checking') return;
    probeHarness(choice);
  }, [harnesses, harnessCheck, probeHarness]);
  const retryHarnesses = useCallback(() => {
    harnessCheckRequest.current++;
    setHarnessCheck(undefined);
    requestHarnesses(request => request + 1);
  }, []);

  const start = useCallback(async (sendDraft: boolean) => {
    if (launching.current) return;
    const scope = draftScope;
    if (draftScopeRef.current !== scope) return;
    const current = readinessRef.current;
    if (!current.ready) {
      const message = current.block ?? 'The session is not ready to start.';
      if (sendDraft) launch({sendFeedback: {failed: true, message: `Session not started. ${message} Your draft remains.`}});
      else drafts.setError(null, message);
      return;
    }
    const {draft} = drafts.getSnapshot(null);
    if (sendDraft && !hasDraftContent(draft)) return;
    launching.current = true;
    didSelectInitial.current = true;
    const request = navigation.current;
    const submitted = sendDraft ? draft : undefined;
    if (submitted) drafts.take(null, submitted);
    drafts.setError(null, undefined);
    const outgoing = submitted ? [outgoingMessage(submitted)] : undefined;
    launch({outgoing, sendFeedback: undefined});
    setStarting(true);
    try {
      const choices = sessionLaunchChoices(harness, newProject);
      if (draftScopeRef.current !== scope) {
        if (submitted) drafts.restore(null, submitted);
        return;
      }
      const result = await client().startSession(harness, choices, newProject);
      const stillHere = navigation.current === request && draftScopeRef.current === scope;
      if (result.status !== 'started') {
        if (submitted) drafts.restore(null, submitted);
        if (result.status === 'project-repaired') {
          projectRepaired(newProject, result.folder, stillHere);
        }
        if (stillHere) {
          const message = result.status === 'project-repaired'
            ? 'Project folder updated. Review the new folder, then start or send again.'
            : submitted ? 'Session not started. Your message remains in the draft.' : 'Session not started.';
          launch({sendFeedback: {message}});
          focusEditor();
        }
        return;
      }
      const {session} = result;
      clearSessionLaunchChoices(harness, choices, newProject);
      setCreated({id: session, title: 'New session', project: newProject ?? null, harness, node: 'local', waiting: false, bound: true, updated: Date.now()});
      drafts.moveNewDraft(session, draft, stillHere);
      if (stillHere) select(session);
      invalidateHistory();
      if (submitted) void send(session, submitted);
      return session;
    } catch (error) {
      const stillHere = navigation.current === request && draftScopeRef.current === scope;
      if (submitted) {
        drafts.restore(null, submitted);
        if (stillHere) {
          launch({sendFeedback: {failed: true,
            message: explain('Session did not start. Your message was not sent.', error)}});
        }
      } else if (stillHere) {
        drafts.setError(null, explain('Could not start the session.', error));
      }
      if (stillHere) focusEditor();
    } finally {
      launching.current = false;
      launch({outgoing: undefined});
      setStarting(false);
    }
  }, [draftScope, harness, drafts, launch, newProject, focusEditor, select, invalidateHistory, projectRepaired, send,
    sessionLaunchChoices, clearSessionLaunchChoices, navigation, didSelectInitial, setCreated]);

  async function startForPrompt() {
    if (hasDraftContent(drafts.getSnapshot(null).draft)) throw new Error('Send or clear the new session draft first.');
    if (draftScopeRef.current !== draftScope) throw new Error('The draft changed. Try again.');
    const current = readinessRef.current;
    if (!current.ready) {
      const message = current.block ?? 'The session is not ready to start.';
      drafts.setError(null, message);
      throw new Error(message);
    }
    const started = await start(false);
    if (!started) throw new Error('The session did not start.');
    return started;
  }

  return {harness, harnesses, harnessCheck, loadFailed, starting, chooseHarness, retryHarnesses, start, startForPrompt,
    scope: draftScope, onModelReady, readiness};
}
