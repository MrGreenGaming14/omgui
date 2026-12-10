// Copyright (c) Meta Platforms, Inc. and affiliates.

import {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {createRoot} from 'react-dom/client';
import '@astryxdesign/core/reset.css';
import '@astryxdesign/core/astryx.css';
import '@astryxdesign/theme-neutral/fonts.css';
import '@astryxdesign/theme-neutral/theme.css';
import {Button} from '@astryxdesign/core/Button';
import {Dialog} from '@astryxdesign/core/Dialog';
import {Icon} from '@astryxdesign/core/Icon';
import {Layout, LayoutContent, LayoutPanel} from '@astryxdesign/core/Layout';
import type {SessionRow} from '../shared/api';
import {Conversation} from './Conversation';
import {createSessionHistoryLoader, type HistoryState} from './history';
import {Sidebar, sessionTitle} from './Sidebar';
import './workspace.css';

type SessionKey = string | null;
type Operation = 'send' | 'interrupt';
interface OperationState {
  send?: boolean;
  interrupt?: boolean;
  error?: string;
  revision?: number;
}
const noRows: SessionRow[] = [];
const newSessionIcon = (
  <svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
    <path d="M12 5v14M5 12h14" />
  </svg>
);

function useCompact() {
  // The native chat-first cutoff is the sidebar width plus 80% of the composer width.
  const [media] = useState(() => matchMedia('(width < 52rem)'));
  const [compact, setCompact] = useState(media.matches);
  useEffect(() => {
    const change = () => setCompact(media.matches);
    media.addEventListener('change', change);
    return () => media.removeEventListener('change', change);
  }, [media]);
  return compact;
}

function explain(message: string, error: unknown) {
  return error instanceof Error && error.message ? `${message} ${error.message}` : message;
}

function Workspace() {
  const compact = useCompact();
  const [picker, setPicker] = useState(false);
  const [history, setHistory] = useState<HistoryState>({status: 'loading'});
  const [{refresh, cancel}] = useState(() => createSessionHistoryLoader(() => window.omgui.listSessions(), setHistory));
  const [created, setCreated] = useState<SessionRow>();
  const [id, setId] = useState<SessionKey>(null);
  const navigation = useRef(0);
  const didSelectInitial = useRef(false);
  const [focusRequest, setFocusRequest] = useState(0);
  const [drafts, setDrafts] = useState(new Map<SessionKey, string>());
  const [operations, setOperations] = useState(new Map<SessionKey, OperationState>());
  const [harnesses, setHarnesses] = useState<string[] | null>(null);
  const [preferredHarness, setHarness] = useState('');
  const [loadFailed, setLoadFailed] = useState(false);
  const [harnessRequest, requestHarnesses] = useState(0);
  const [starting, setStarting] = useState(false);

  const focusEditor = useCallback(() => {
    setFocusRequest(request => request + 1);
  }, []);

  const select = useCallback((session: SessionKey) => {
    didSelectInitial.current = true;
    navigation.current++;
    setId(session);
    setPicker(false);
    focusEditor();
  }, [focusEditor]);

  const refreshHistory = useCallback(() => { void refresh({background: true}); }, [refresh]);
  const selectFromRail = useCallback((session: SessionKey) => {
    select(session);
    refreshHistory();
  }, [select, refreshHistory]);
  const closePicker = useCallback(() => setPicker(false), []);

  useEffect(() => {
    void refresh();
    window.addEventListener('focus', refreshHistory);
    return () => {
      window.removeEventListener('focus', refreshHistory);
      cancel();
    };
  }, [refresh, refreshHistory, cancel]);

  useEffect(() => {
    if (didSelectInitial.current || history.status !== 'ready') return;
    didSelectInitial.current = true;
    if (history.rows[0]) select(history.rows[0].id);
    else focusEditor();
  }, [history, select, focusEditor]);

  useEffect(() => {
    if (id !== null) return;
    let cancelled = false;
    setLoadFailed(false);
    window.omgui.harnesses().then(
      available => { if (!cancelled) setHarnesses(available); },
      () => { if (!cancelled) setLoadFailed(true); },
    );
    return () => { cancelled = true; };
  }, [id, harnessRequest]);

  useEffect(() => {
    function newSession(event: KeyboardEvent) {
      if (!(event.ctrlKey || event.metaKey) || event.shiftKey || event.altKey || event.repeat || event.key.toLowerCase() !== 'n') return;
      event.preventDefault();
      select(null);
    }
    window.addEventListener('keydown', newSession);
    return () => window.removeEventListener('keydown', newSession);
  }, [select]);

  useEffect(() => {
    if (!compact) setPicker(false);
  }, [compact]);

  const historyRows = history.status === 'loading' ? noRows : history.rows ?? noRows;
  const rows = useMemo(() => created && !historyRows.some(row => row.id === created.id)
    ? [created, ...historyRows] : historyRows, [created, historyRows]);
  const active = rows.find(row => row.id === id);
  const harness = harnesses?.includes(preferredHarness) ? preferredHarness : harnesses?.[0] ?? '';
  const draft = drafts.get(id) ?? '';
  const operation = operations.get(id);

  function patchOperation(session: SessionKey, update: (current: OperationState) => OperationState) {
    setOperations(current => new Map(current).set(session, update(current.get(session) ?? {})));
  }

  function updateDraft(value: string) {
    didSelectInitial.current = true;
    setDrafts(current => {
      const next = new Map(current);
      if (value) next.set(id, value);
      else next.delete(id);
      return next;
    });
  }

  function invalidate(session: string) {
    patchOperation(session, current => ({...current, revision: (current.revision ?? 0) + 1}));
  }

  async function run(session: string, kind: Operation, callback: () => Promise<void>, onFailure?: () => void) {
    patchOperation(session, current => ({...current, [kind]: true, error: undefined}));
    try {
      await callback();
    } catch (error) {
      onFailure?.();
      patchOperation(session, current => ({...current, error: explain(kind === 'send'
        ? 'Could not send the message.' : 'Could not interrupt the session.', error)}));
    } finally {
      patchOperation(session, current => ({...current, [kind]: false}));
      invalidate(session);
      refreshHistory();
    }
  }

  async function send(session: string, text: string) {
    setDrafts(current => {
      if (current.get(session) !== text) return current;
      const next = new Map(current);
      next.delete(session);
      return next;
    });
    await run(session, 'send', () => window.omgui.send(session, text), () => {
      setDrafts(current => {
        const unsent = current.get(session);
        return new Map(current).set(session, unsent ? `${text}\n\n${unsent}` : text);
      });
    });
  }

  async function start(sendDraft: boolean) {
    if (!harness || starting) return;
    didSelectInitial.current = true;
    const request = navigation.current;
    patchOperation(null, current => ({...current, error: undefined}));
    setStarting(true);
    try {
      const session = await window.omgui.startSession(harness);
      const stillHere = navigation.current === request;
      if (!session) {
        if (stillHere) focusEditor();
        return;
      }
      setCreated({id: session, title: 'New session', project: null, harness, node: 'local', waiting: false, bound: true, updated: Date.now()});
      setDrafts(current => {
        const latest = current.get(null);
        if ((!stillHere && latest !== draft) || !latest) return current;
        const next = new Map(current);
        next.delete(null);
        next.set(session, latest);
        return next;
      });
      if (stillHere) select(session);
      refreshHistory();
      if (sendDraft) void send(session, draft);
    } catch (error) {
      patchOperation(null, current => ({...current, error: explain('Could not start the session.', error)}));
      if (navigation.current === request) focusEditor();
    } finally {
      setStarting(false);
    }
  }

  function showPicker() {
    setPicker(true);
    refreshHistory();
  }

  const sidebarProps = {
    history, rows, selection: id, newSessionIcon,
    onSelect: selectFromRail,
    onRetry: refreshHistory,
  };

  return (
    <Layout height="fill" padding={0} className="workspace"
      start={compact ? undefined : (
        <LayoutPanel width="17rem" padding={0} hasDivider isScrollable={false} className="workspace-rail">
          <Sidebar {...sidebarProps} />
        </LayoutPanel>
      )}
      content={
        <LayoutContent padding={0} isScrollable={false} className="workspace-chat">
          <Conversation
            key={id === null ? 'new' : `session:${id}`}
            id={id}
            title={active ? sessionTitle(active) : id ? 'Session' : 'New session'}
            project={active?.project}
            harness={id ? active?.harness : harness}
            waiting={active?.waiting ?? false}
            draft={draft}
            updateDraft={updateDraft}
            focusRequest={focusRequest}
            revision={operation?.revision ?? 0}
            sending={operation?.send ?? false}
            interrupting={operation?.interrupt ?? false}
            error={operation?.error}
            newSession={{harness, harnesses, loadFailed, starting,
              chooseHarness: choice => { didSelectInitial.current = true; setHarness(choice); },
              retryHarnesses: () => requestHarnesses(request => request + 1), start: sendDraft => void start(sendDraft)}}
            send={() => { if (id) void send(id, draft); }}
            interrupt={() => { if (id) void run(id, 'interrupt', () => window.omgui.interrupt(id)); }}
            answer={async (decision, values, reason) => {
              if (!id) return;
              await window.omgui.answer(id, decision, values, reason);
              invalidate(id);
              refreshHistory();
            }}
            retry={() => { if (id) invalidate(id); }}
            onSettled={refreshHistory}
            compactNav={compact && <Button label="Sessions" size="sm" variant="ghost" icon={<Icon icon="viewColumns" size="sm" />} onClick={showPicker} />}
            compactNew={compact && <Button label="New session" tooltip="New session" size="sm" variant="ghost" isIconOnly
              icon={newSessionIcon}
              onClick={() => select(null)} />}
          />
          {compact && (
            <Dialog aria-label="Sessions" isOpen={picker} onOpenChange={setPicker} width="min(90vw, 23rem)" maxHeight="min(75dvh, 38rem)" padding={0}>
              <Sidebar {...sidebarProps} onClose={closePicker} />
            </Dialog>
          )}
        </LayoutContent>
      }
    />
  );
}

createRoot(document.getElementById('root')!).render(<Workspace />);
