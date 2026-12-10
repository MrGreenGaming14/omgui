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
import {Text} from '@astryxdesign/core/Text';
import {FilesPanel} from './FilesPanel';
import {TerminalPanel} from './TerminalPanel';
import {DiffPanel} from './DiffPanel';
import {JamPanel} from './JamPanel';
import type {HarnessChoice, SessionRow, UserTileDef} from '../shared/api';
import {useConversationTiles} from './Conversation';
import {emptyDraft, restoreDraft, sendDraft as deliverDraft, type Draft} from './promptDraft';
import {createSessionHistoryLoader, groupSessions, previousVisibleSession, sessionSections, sessionTitle, type HistoryState} from './history';
import {Sidebar, type SidebarPage} from './Sidebar';
import {NotesPanel} from './NotesPanel';
import {PreferencesPanel, useDesktopPreferences} from './PreferencesPanel';
import {sessionLaunchChoices, clearSessionLaunchChoices} from './SessionControls';
import {UsagePanel} from './Usage';
import type {UsageSelection} from './usageModel';
import {UpdatesPanel} from './Updates';
import {TileWorkbench, type TileAuthorStart} from './tiling/TileWorkbench';
import {UserTileBody} from './UserTile';
import {UserTileAuthor} from './UserTileAuthor';
import './workspace.css';

type SessionKey = string | null;
type Operation = 'send' | 'interrupt';
interface OperationState {
  send?: boolean;
  interrupt?: boolean;
  error?: string;
  revision?: number;
}
type TileCatalog = {status: 'loading' | 'ready' | 'error'; definitions: UserTileDef[]};
const noRows: SessionRow[] = [];
const newSessionIcon = (
  <svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
    <path d="M12 5v14M5 12h14" />
  </svg>
);
const manageTilesIcon = (
  <svg aria-hidden="true" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeLinecap="round" strokeLinejoin="round">
    <path d="M6 4 2 8l4 4m4-8 4 4-4 4" />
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

const projectPanels = {files: FilesPanel, terminal: TerminalPanel, diff: DiffPanel};

function ProjectTool({tile, active, detached}: {tile: keyof typeof projectPanels; active?: SessionRow; detached: boolean}) {
  if (!active?.project) return <Text role="status">Select a conversation with a registered local project folder.</Text>;
  const Panel = projectPanels[tile];
  return <Panel key={`${active.id}:${active.project}:${detached}`} session={active.id} project={active.project} />;
}

function explain(message: string, error: unknown) {
  return error instanceof Error && error.message ? `${message} ${error.message}` : message;
}

function Workspace() {
  const compact = useCompact();
  useDesktopPreferences();
  const [picker, setPicker] = useState(false);
  const [page, setPage] = useState<{name: SidebarPage; selection?: UsageSelection} | null>(null);
  const openPage = useCallback((name: SidebarPage, selection?: UsageSelection) => {
    // Keep the compact Sessions dialog beneath Usage so its opener survives.
    if (name !== 'Usage') setPicker(false);
    setPage({name, selection});
  }, []);
  const [history, setHistory] = useState<HistoryState>({status: 'loading'});
  const [{refresh, cancel}] = useState(() => createSessionHistoryLoader(() => window.omgui.listSessions(), setHistory));
  const [pins, setPins] = useState<Set<string> | null>(null);
  const [pinError, setPinError] = useState<string | null>(null);
  const loadPins = useCallback(async () => {
    try {
      setPins(new Set(await window.omgui.listSessionPins()));
      setPinError(null);
    } catch {
      setPinError('Could not load session pins.');
    }
  }, []);
  useEffect(() => { void loadPins(); }, [loadPins]);
  const changePin = useCallback(async (session: string, pinned: boolean) => {
    try {
      await window.omgui.setSessionPinned(session, pinned);
      setPins(current => {
        const next = new Set(current);
        if (pinned) next.add(session);
        else next.delete(session);
        return next;
      });
      setPinError(null);
    } catch {
      setPinError(`Could not ${pinned ? 'pin' : 'unpin'} the session.`);
    }
  }, []);
  const [created, setCreated] = useState<SessionRow>();
  const [id, setId] = useState<SessionKey>(null);
  const navigation = useRef(0);
  const didSelectInitial = useRef(false);
  const [focusRequest, setFocusRequest] = useState(0);
  const [drafts, setDrafts] = useState(new Map<SessionKey, Draft>());
  const [operations, setOperations] = useState(new Map<SessionKey, OperationState>());
  const [harnesses, setHarnesses] = useState<HarnessChoice[] | null>(null);
  const [preferredHarness, setHarness] = useState('');
  const [loadFailed, setLoadFailed] = useState(false);
  const [harnessRequest, requestHarnesses] = useState(0);
  const [starting, setStarting] = useState(false);
  const [tileCatalog, setTileCatalog] = useState<TileCatalog>({status: 'loading', definitions: []});
  const tileRequest = useRef(0);
  const [tileAuthor, setTileAuthor] = useState<{initial?: TileAuthorStart}>();

  const reloadTiles = useCallback(async () => {
    const request = ++tileRequest.current;
    setTileCatalog(current => current.status === 'loading' ? current : {...current, status: 'loading'});
    try {
      const definitions = await window.omgui.userTiles();
      if (request === tileRequest.current) setTileCatalog({status: 'ready', definitions});
    } catch (error) {
      if (request === tileRequest.current) setTileCatalog({status: 'error', definitions: []});
      throw error;
    }
  }, []);
  const retryTiles = useCallback(() => { void reloadTiles().catch(() => {}); }, [reloadTiles]);
  const invalidateTiles = useCallback(() => {
    tileRequest.current++;
    setTileCatalog(current => current.status === 'loading' ? current : {...current, status: 'loading'});
  }, []);
  function showTileAuthor(initial?: TileAuthorStart) {
    if (tileCatalog.status === 'error') retryTiles();
    setTileAuthor({initial});
  }

  useEffect(() => {
    retryTiles();
    return () => { tileRequest.current++; };
  }, [retryTiles]);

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
    const reload = () => { setHarness(''); requestHarnesses(value => value + 1); };
    window.addEventListener('omgui-default-harness-changed', reload);
    return () => window.removeEventListener('omgui-default-harness-changed', reload);
  }, []);

  useEffect(() => {
    if (id !== null) return;
    let cancelled = false;
    setHarnesses(null);
    setLoadFailed(false);
    window.omgui.harnesses().then(
      available => { if (!cancelled) setHarnesses(available); },
      () => { if (!cancelled) setLoadFailed(true); },
    );
    return () => { cancelled = true; };
  }, [id, harnessRequest]);

  useEffect(() => {
    if (!compact) setPicker(false);
  }, [compact]);

  const historyRows = history.status === 'loading' ? noRows : history.rows ?? noRows;
  const rows = useMemo(() => created && !historyRows.some(row => row.id === created.id)
    ? [created, ...historyRows] : historyRows, [created, historyRows]);
  const [search, setSearch] = useState('');
  const [expanded, setExpanded] = useState(new Map<string, boolean>());
  const setProjectExpanded = useCallback((project: string, open: boolean) => {
    setExpanded(current => new Map(current).set(project, open));
  }, []);
  const terms = useMemo(() => search.toLocaleLowerCase().trim().split(/\s+/).filter(Boolean), [search]);
  const searching = terms.length > 0;
  const groups = useMemo(() => groupSessions(rows, terms, pins), [rows, terms, pins]);
  const sections = useMemo(() => sessionSections(groups, searching, expanded, id), [groups, searching, expanded, id]);

  const workspaceShortcut = useCallback((event: KeyboardEvent) => {
    if (event.defaultPrevented) return;
    if (event.key === 'Tab' && event.ctrlKey && event.shiftKey && !event.altKey && !event.metaKey) {
      const target = event.target as Element | null;
      if (event.isComposing || picker || page || tileAuthor ||
        (target?.nodeType === Node.ELEMENT_NODE && target.closest('dialog, [role="dialog"], [role="alertdialog"]'))) return;
      event.preventDefault();
      if (event.repeat) return;
      const previous = previousVisibleSession(sections, id);
      if (previous !== undefined) select(previous);
      return;
    }
    if (!(event.ctrlKey || event.metaKey) || event.shiftKey || event.altKey
      || event.repeat || event.key.toLowerCase() !== 'n') return;
    event.preventDefault();
    select(null);
  }, [id, page, picker, sections, select, tileAuthor]);
  useEffect(() => {
    window.addEventListener('keydown', workspaceShortcut);
    return () => window.removeEventListener('keydown', workspaceShortcut);
  }, [workspaceShortcut]);

  const active = rows.find(row => row.id === id);
  const harness = harnesses?.find(row => row.id === preferredHarness && row.unavailableReason === null)?.id
    ?? harnesses?.find(row => row.unavailableReason === null)?.id ?? '';
  const draft = drafts.get(id) ?? emptyDraft;
  const operation = operations.get(id);

  function patchOperation(session: SessionKey, update: (current: OperationState) => OperationState) {
    setOperations(current => new Map(current).set(session, update(current.get(session) ?? {})));
  }

  function updateDraft(value: Draft) {
    didSelectInitial.current = true;
    setDrafts(current => {
      const next = new Map(current);
      if (value.text || value.images.length) next.set(id, value);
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

  async function send(session: string, submitted: Draft) {
    setDrafts(current => {
      if (current.get(session) !== submitted) return current;
      const next = new Map(current);
      next.delete(session);
      return next;
    });
    await run(session, 'send', () => deliverDraft(session, submitted), () => {
      setDrafts(current => new Map(current).set(session, restoreDraft(submitted, current.get(session))));
    });
  }

  async function start(sendDraft: boolean) {
    if (!harness || starting) return;
    didSelectInitial.current = true;
    const request = navigation.current;
    patchOperation(null, current => ({...current, error: undefined}));
    setStarting(true);
    try {
      const choices = sessionLaunchChoices(harness);
      const session = await window.omgui.startSession(harness, choices);
      const stillHere = navigation.current === request;
      if (!session) {
        if (stillHere) focusEditor();
        return;
      }
      clearSessionLaunchChoices(harness, choices);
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
    history, sections, search, searching, onSearch: setSearch, onSetProjectExpanded: setProjectExpanded,
    selection: id, newSessionIcon,
    pins, pinError, onPin: changePin, onRetryPins: loadPins,
    onSelect: selectFromRail,
    onRetry: refreshHistory,
    onOpenPage: openPage,
  };

  const conversation = useConversationTiles({
    id,
    title: active ? sessionTitle(active) : id ? 'Session' : 'New session',
    project: active?.project,
    harness: id ? active?.harness : harness,
    waiting: active?.waiting ?? false,
    draft,
    updateDraft,
    pasteError: error => patchOperation(id, current => ({...current, error})),
    focusRequest,
    revision: operation?.revision ?? 0,
    sending: operation?.send ?? false,
    interrupting: operation?.interrupt ?? false,
    error: operation?.error,
    newSession: {harness, harnesses, loadFailed, starting,
      chooseHarness: choice => { didSelectInitial.current = true; setHarness(choice); },
      retryHarnesses: () => requestHarnesses(request => request + 1), start: sendDraft => void start(sendDraft)},
    send: () => { if (id) void send(id, draft); },
    interrupt: () => { if (id) void run(id, 'interrupt', () => window.omgui.interrupt(id)); },
    answer: async (decision, values, reason) => {
      if (!id) return;
      await window.omgui.answer(id, decision, values, reason);
      invalidate(id);
      refreshHistory();
    },
    retry: () => { if (id) invalidate(id); },
    onSettled: refreshHistory,
    compactNav: compact && (
      <>
        <Button label="Sessions" size="sm" variant="ghost" icon={<Icon icon="viewColumns" size="sm" />} onClick={showPicker} />
        <Button label="Manage tiles" tooltip="Manage tiles" size="sm" variant="ghost" isIconOnly
          icon={manageTilesIcon} onClick={() => showTileAuthor()} />
        <Dialog aria-label="Sessions" isOpen={picker} onOpenChange={setPicker} width="min(90vw, 23rem)" maxHeight="min(75dvh, 38rem)" padding={0}>
          <Sidebar {...sidebarProps} onClose={closePicker} />
        </Dialog>
      </>
    ),
    compactNew: compact && (
      <Button label="New session" tooltip="New session" size="sm" variant="ghost" isIconOnly
        icon={newSessionIcon}
        onClick={() => select(null)} />
    ),
  });

  return (
    <div className="workspace" onKeyDown={event => workspaceShortcut(event.nativeEvent)}>
      <TileWorkbench compact={compact} definitions={tileCatalog.definitions}
        author={{status: tileCatalog.status, open: showTileAuthor, retry: retryTiles}}
        renderTile={(tile, visible, detached) => tile === 'sidebar' ? <Sidebar {...sidebarProps} />
          : tile === 'notes' ? <NotesPanel project={active?.project ?? null} />
          : tile === 'jam' || tile === 'jam.board' || tile === 'jam.graph'
            ? visible.has(tile) && <JamPanel tile={tile} sessionId={id} />
          : tile === 'files' || tile === 'terminal' || tile === 'diff'
            ? visible.has(tile) && <ProjectTool tile={tile} active={active} detached={detached} />
          : conversation.renderTile(tile, visible, detached)}
        renderUserTile={(instance, definition) =>
          <UserTileBody instance={instance} definition={definition} session={id} revision={operation?.revision} />} />
      {page && <Dialog aria-label={page.name} isOpen width="min(90vw, 48rem)" maxHeight="85dvh"
        onOpenChange={open => { if (!open) setPage(null); }}>
        {page.name === 'Usage' ? <UsagePanel selection={page.selection} /> : page.name === 'Updates' ? <UpdatesPanel /> : <PreferencesPanel page={page.name} />}
        <Button label="Close" size="sm" variant="secondary" onClick={() => setPage(null)} />
      </Dialog>}
      {tileAuthor && <UserTileAuthor definitions={tileCatalog.definitions} initial={tileAuthor.initial}
        onMutationStart={invalidateTiles} onChanged={reloadTiles} onClose={() => setTileAuthor(undefined)} />}
      {conversation.portals}
    </div>
  );
}

createRoot(document.getElementById('root')!).render(<Workspace />);
