// Copyright (c) Meta Platforms, Inc. and affiliates.

import {useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState} from 'react';
import '@astryxdesign/core/reset.css';
import '@astryxdesign/core/astryx.css';
import '@astryxdesign/theme-neutral/fonts.css';
import '@astryxdesign/theme-neutral/theme.css';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {PlusIcon} from './SidebarIcons';
import {Heading, Text} from '@astryxdesign/core/Text';
import {FilesPanel} from './FilesPanel';
import {TerminalPanel} from './TerminalPanel';
import {DiffPanel} from './DiffPanel';
import {JamPanel} from './JamPanel';
import {BackgroundJobsPanel, LiveAgentsPanel} from './AgentsJobsPanels';
import {SideQuestionsPanel} from './BtwPanel';
import {HarnessesPanel} from './HarnessesPanel';
import {SessionTreePanel} from './SessionTreePanel';
import type {DeliveryOutcome, HarnessChoice, SessionRow, UserTileCatalog} from '../shared/api';
import {ConversationTile, ConversationTilesProvider, type QueuedAction} from './Conversation';
import {ComposerIcon} from './ComposerIcons';
import type {BusySendMode} from '../shared/preferences';
import type {ProjectWorkspace} from '../shared/projects';
import {changeDraftText, emptyDraft, hasDraftContent, sendDraft as deliverDraft, type Draft} from './promptDraft';
import {createDraftStore} from './draftStore';
import {outgoingMessage, type Outgoing} from './outgoing';
import {createTranscriptStore} from './transcriptModel';
import {createSessionHistoryLoader, groupSessions, previousVisibleSession, sessionSections, sessionTitle, showSession, type HistoryState} from './history';
import {formatShortcut, KEYMAP, matchCustomShortcut, matchShortcut, type WorkspaceShortcutId} from './keymap';
import {createSessionChangeFeed} from './sessionChanges';
import {firstVisibleSession, nextVisibleSession, stepProjectSession} from './sessionNavigation';
import {Sidebar, type SidebarPage} from './Sidebar';
import {NotesPanel} from './NotesPanel';
import {AppearanceSettings, PreferencesPanel, useDesktopPreferences, type ChatRulesContext, type SettingsLeaveGuard} from './PreferencesPanel';
import {SandboxPanel, ToolsPanel} from './ToolsPanel';
import {sessionLaunchChoices, clearSessionLaunchChoices, effortLabel, type ComposerControlAccess} from './SessionControls';
import {UsagePanel} from './Usage';
import type {UsageSelection} from './usageModel';
import {UpdatesPanel} from './Updates';
import {ProcessManagerTile} from './ProcessManagerTile';
import {SurfacesTile} from './SurfacesTile';
import {MobileNav} from './MobileNav';
import {SessionsScreen} from './SessionsScreen';
import {ProjectsScreen} from './ProjectsScreen';
import {PeersTile} from './PeersPanel';
import {RemoteShellPanel} from './RemoteShellPanel';
import {TileWorkbench, type TileAuthorStart, type TileWorkbenchCommands} from './tiling/TileWorkbench';
import {LayoutTemplates} from './tiling/LayoutTemplates';
import type {PickerAction} from './tiling/CommandPicker';
import {electronLayoutToProfileLayout, profileLayoutForSave, profileLayoutToElectronLayout} from './tiling/model';
import type {ProfileButtonContext, ProfileLayout} from '../shared/profiles';
import {ProfilesPanel} from './ProfilesPanel';
import {ButtonsPanel} from './ButtonsPanel';
import {ProfileButtonBar, useButtonRunner} from './ProfileButtons';
import {buttonShortcuts, type RendererActionHost} from './buttonActions';
import {buildButtonContext} from './buttonContext';
import {createActionSession} from './actionSession';
import {placedButtons} from './profilesModel';
import {profilesStore, useProfiles} from './profilesStore';
import {ModelsScreen, AgentDefinitionsScreen, WorkflowsScreen} from './DomainScreens';
import {UserTileBody} from './UserTile';
import {UserTileAuthor} from './UserTileAuthor';
import './workspace.css';
import './theme.css';
import {activeThemeId, editTheme, refreshTheme} from './liveTheme';

type SessionKey = string | null;
type SendFeedback = {message: string; failed?: boolean};
type QueuedSubmission = {receipt: string; draft: Draft; withdrawal?: {action: QueuedAction; navigation: number}};
interface OperationState {
  send?: boolean;
  outgoing?: Outgoing[];
  interrupt?: boolean;
  reconnect?: boolean;
  sendFeedback?: SendFeedback;
  deliveryFailure?: SendFeedback;
  revision?: number;
}
type TileCatalog = Pick<UserTileCatalog, 'definitions' | 'unavailable' | 'notices'> & {status: 'loading' | 'ready' | 'error'};
const tileRefreshMs = 1_000;
const noRows: SessionRow[] = [];
const newSessionIcon = <Icon icon={PlusIcon} size="sm" />;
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

function ProjectTool({tile, active, detached, projectsRevision}: {
  tile: keyof typeof projectPanels; active?: SessionRow; detached: boolean; projectsRevision: number;
}) {
  if (!active?.project || active.id.startsWith('peer:')) {
    return <Text role="status">These tools require a local chat in its registered project folder.</Text>;
  }
  const Panel = projectPanels[tile];
  const revision = tile === 'terminal' ? '' : projectsRevision;
  return <Panel key={`${active.id}:${active.project}:${detached}:${revision}`} session={active.id} project={active.project} />;
}

function explain(message: string, error: unknown) {
  return error instanceof Error && error.message ? `${message} ${error.message}` : message;
}

type WorkspacePage = {name: Exclude<SidebarPage, 'Accounts'>; selection?: UsageSelection; rules?: ChatRulesContext; accounts?: boolean};

export function Workspace() {
  const compact = useCompact();
  const busyMessageMode = useDesktopPreferences();
  const notesCloseRequest = useRef<((id: number) => void) | null>(null);
  useLayoutEffect(() => window.omgui.onNotesCloseRequested(id => {
    if (notesCloseRequest.current) notesCloseRequest.current(id);
    else void window.omgui.answerNotesClose(id, 'allow');
  }), []);
  const [picker, setPicker] = useState(false);
  const [page, setPage] = useState<WorkspacePage | null>(null);
  const [projectsOpen, setProjectsOpen] = useState(false);
  const [inboxOpen, setInboxOpen] = useState(false);
  const workspacePage = useRef<HTMLDialogElement>(null);
  const sessionsPicker = useRef<HTMLDialogElement>(null);
  // Settings registers while open, so anything that would replace it asks first about unapplied input.
  const settingsLeave = useRef<SettingsLeaveGuard | null>(null);
  const changePage = useCallback((next: WorkspacePage | null, then?: () => void) => {
    const go = () => {
      setPage(next);
      then?.();
    };
    const leave = settingsLeave.current;
    if (leave) leave(go);
    else go();
  }, []);
  const openPage = useCallback((name: SidebarPage, selection?: UsageSelection) => {
    changePage(name === 'Accounts' ? {name: 'Settings', accounts: true} : {name, selection}, () => {
      // Keep the compact Sessions dialog beneath Usage so its opener survives.
      if (name !== 'Usage') setPicker(false);
    });
  }, [changePage]);
  const [history, setHistory] = useState<HistoryState>({status: 'loading'});
  const [{refresh, invalidate: invalidateHistory, cancel, markSeen, remove}] = useState(() =>
    createSessionHistoryLoader(() => window.omgui.listSessions(), setHistory));
  const [sessionChanges] = useState(createSessionChangeFeed);
  const [transcripts] = useState(() => createTranscriptStore(session => window.omgui.transcript(session)));
  const [pins, setPins] = useState<Set<string> | null>(null);
  const [projectPins, setProjectPins] = useState<Set<string> | null>(null);
  const [pinError, setPinError] = useState<string | null>(null);
  const [projectNames, setProjectNames] = useState<string[]>([]);
  const [projectListError, setProjectListError] = useState(false);
  const projectListRequest = useRef(0);
  const loadProjects = useCallback(async () => {
    const request = ++projectListRequest.current;
    try {
      const names = await window.omgui.listNoteProjects();
      if (request !== projectListRequest.current) return;
      setProjectNames(names);
      setProjectListError(false);
    } catch {
      if (request === projectListRequest.current) setProjectListError(true);
    }
  }, []);
  const loadPins = useCallback(async () => {
    try {
      const [sessions, projects] = await Promise.all([window.omgui.listSessionPins(), window.omgui.listProjectPins()]);
      setPins(new Set(sessions));
      setProjectPins(new Set(projects));
      setPinError(null);
    } catch {
      setPinError('Could not load pins.');
    }
  }, []);
  useEffect(() => { void loadPins(); }, [loadPins]);
  const changePin = useCallback(async (kind: 'session' | 'project', name: string, pinned: boolean) => {
    try {
      if (kind === 'session') await window.omgui.setSessionPinned(name, pinned);
      else await window.omgui.setProjectPinned(name, pinned);
      const update = kind === 'session' ? setPins : setProjectPins;
      update(current => {
        const next = new Set(current);
        if (pinned) next.add(name);
        else next.delete(name);
        return next;
      });
      setPinError(null);
    } catch {
      setPinError(`Could not ${pinned ? 'pin' : 'unpin'} the ${kind}.`);
    }
  }, []);
  const [created, setCreated] = useState<SessionRow>();
  const [selectedId, setId] = useState<SessionKey>();
  const id = selectedId ?? null;
  const selection = useRef<SessionKey>(null);
  const listedSelection = useRef<SessionKey>(null);
  const [newProject, setNewProject] = useState<string>();
  const [draftWorkspace, setDraftWorkspace] = useState<{project: string; folder?: ProjectWorkspace}>();
  const navigation = useRef(0);
  const didSelectInitial = useRef(false);
  const [focusRequest, setFocusRequest] = useState(0);
  const composerEditor = useRef<HTMLTextAreaElement>(null);
  const [controlAccess, setControlAccess] = useState<ComposerControlAccess>();
  const composerActions = useMemo((): PickerAction[] | undefined => {
    if (!controlAccess || controlAccess.disabled) return;
    return controlAccess.efforts.filter(level => level !== controlAccess.effort).map(level => ({
      id: `composer.effort.${level}`,
      label: `Effort: ${effortLabel(level)}`,
      description: 'Change reasoning effort for this model',
      run: () => { void controlAccess.select('effort', level); },
    }));
  }, [controlAccess]);
  const [drafts] = useState(createDraftStore);
  const [operations, setOperations] = useState(new Map<SessionKey, OperationState>());
  const [sendingSessions] = useState(() => new Set<string>());
  const [queued, setQueued] = useState(() => new Map<string, Map<string, QueuedSubmission>>());
  const pendingDeliveries = useRef(queued);
  const launching = useRef(false);
  const [harnesses, setHarnesses] = useState<HarnessChoice[] | null>(null);
  const [preferredHarness, setHarness] = useState('');
  const [loadFailed, setLoadFailed] = useState(false);
  const [harnessRequest, requestHarnesses] = useState(0);
  const harnessProbe = useRef(-1);
  const [starting, setStarting] = useState(false);
  const [tileCatalog, setTileCatalog] = useState<TileCatalog>({status: 'loading', definitions: [], unavailable: [], notices: []});
  const tileRequest = useRef(0);
  const tileRevision = useRef<string | null>(null);
  const [tileAuthor, setTileAuthor] = useState<{initial?: TileAuthorStart}>();
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [templateName, setTemplateName] = useState<string>();
  const [revealSidebarRequest, setRevealSidebarRequest] = useState(0);
  const [searchFocusRequest, setSearchFocusRequest] = useState(0);
  const [projectsRevision, setProjectsRevision] = useState(0);

  useEffect(() => {
    if (!newProject) return;
    let request = 0;
    const load = async () => {
      const revision = ++request;
      try {
        const folder = await window.omgui.projectWorkspace(newProject);
        if (revision === request) setDraftWorkspace({project: newProject, folder});
      } catch {
        if (revision === request) setDraftWorkspace({project: newProject});
      }
    };
    void load();
    window.addEventListener('focus', load);
    return () => {
      request++;
      window.removeEventListener('focus', load);
    };
  }, [newProject, projectsRevision]);

  const reloadTiles = useCallback(async () => {
    const request = ++tileRequest.current;
    try {
      const catalog = await window.omgui.userTiles(tileRevision.current);
      if (catalog && request === tileRequest.current) {
        tileRevision.current = catalog.revision;
        const {definitions, unavailable, notices} = catalog;
        setTileCatalog({status: 'ready', definitions, unavailable, notices});
      }
    } catch (error) {
      if (request === tileRequest.current) {
        tileRevision.current = null;
        setTileCatalog(current => current.status === 'error' ? current : {status: 'error', definitions: [], unavailable: [], notices: []});
      }
      throw error;
    }
  }, []);
  const retryTiles = useCallback(() => { void reloadTiles().catch(() => {}); }, [reloadTiles]);
  const showTileAuthor = useCallback((initial?: TileAuthorStart) => {
    if (tileCatalog.status === 'error') retryTiles();
    setTileAuthor({initial});
  }, [tileCatalog.status, retryTiles]);

  useEffect(() => {
    if (!window.omgui.webAccess) {
      const refresh = () => { if (document.visibilityState === 'visible') void reloadTiles().catch(() => {}); };
      refresh();
      window.addEventListener('omgui-workspace-changed', refresh);
      window.addEventListener('focus', refresh);
      document.addEventListener('visibilitychange', refresh);
      return () => {
        window.removeEventListener('omgui-workspace-changed', refresh);
        window.removeEventListener('focus', refresh);
        document.removeEventListener('visibilitychange', refresh);
        tileRequest.current++;
      };
    }
    let timer: number | undefined;
    let disposed = false;
    async function refresh() {
      try {
        await reloadTiles();
      } catch {
        // Keep watching so an unavailable profile can recover without a restart.
      } finally {
        if (!disposed) timer = window.setTimeout(() => void refresh(), tileRefreshMs);
      }
    }
    void refresh();
    return () => {
      disposed = true;
      window.clearTimeout(timer);
      tileRequest.current++;
    };
  }, [reloadTiles]);

  const focusEditor = useCallback(() => {
    setFocusRequest(request => request + 1);
  }, []);

  const activateSession = useCallback((session: SessionKey, project?: string) => {
    didSelectInitial.current = true;
    navigation.current++;
    selection.current = session;
    markSeen(session);
    setId(session);
    setNewProject(project);
    setPicker(false);
  }, [markSeen]);

  const select = useCallback((session: SessionKey, project?: string) => {
    activateSession(session, project);
    focusEditor();
  }, [activateSession, focusEditor]);

  const refreshHistory = useCallback(() => { void refresh({background: true}); }, [refresh]);
  const newSession = useCallback(() => select(null), [select]);
  const closePicker = useCallback(() => setPicker(false), []);

  useEffect(() => {
    let initialized = false;
    const unsubscribe = sessionChanges.subscribe(() => {
      if (initialized) {
        invalidateHistory();
      } else {
        // The subscription handshakes with a resync or an unavailable
        // status. Read after that baseline instead of reading twice on boot.
        initialized = true;
        refreshHistory();
      }
    });
    const disconnect = sessionChanges.connect(listener => window.omgui.watchSessionChanges(listener));
    void loadProjects();
    const refreshSidebar = () => { sessionChanges.resync(); void loadProjects(); };
    const workspaceChanged = () => { refreshSidebar(); void loadPins(); };
    window.addEventListener('focus', refreshSidebar);
    window.addEventListener('omgui-workspace-changed', workspaceChanged);
    return () => {
      window.removeEventListener('omgui-workspace-changed', workspaceChanged);
      disconnect();
      unsubscribe();
      window.removeEventListener('focus', refreshSidebar);
      projectListRequest.current++;
      cancel();
    };
  }, [refreshHistory, invalidateHistory, cancel, loadProjects, loadPins, sessionChanges]);

  useEffect(() => {
    if (didSelectInitial.current || history.status !== 'ready') return;
    didSelectInitial.current = true;
    const initial = history.rows.find(row => !row.delegated);
    if (initial) activateSession(initial.id);
    else setId(null);
  }, [history, activateSession]);

  useEffect(() => {
    const reload = () => { setHarness(''); requestHarnesses(value => value + 1); };
    window.addEventListener('omgui-default-harness-changed', reload);
    return () => window.removeEventListener('omgui-default-harness-changed', reload);
  }, []);

  useEffect(() => {
    if (history.status === 'loading' || harnessProbe.current === harnessRequest) return;
    harnessProbe.current = harnessRequest;
    setHarnesses(null);
    setLoadFailed(false);
    // Probe once in the background after history loads; navigating between
    // sessions must not run every adapter's availability command again.
    window.omgui.harnesses().then(
      available => { if (harnessProbe.current === harnessRequest) setHarnesses(available); },
      () => { if (harnessProbe.current === harnessRequest) setLoadFailed(true); },
    );
  }, [history.status, harnessRequest]);

  useEffect(() => {
    if (!compact) setPicker(false);
  }, [compact]);

  const historyRows = history.status === 'loading' ? noRows : history.rows ?? noRows;
  const rows = useMemo(() => created && !historyRows.some(row => row.id === created.id)
    ? [created, ...historyRows] : historyRows, [created, historyRows]);
  const [search, setSearch] = useState('');
  const [showDelegated, setShowDelegated] = useState(false);
  const hasDelegated = useMemo(() => rows.some(row => row.delegated), [rows]);
  const visibleRows = useMemo(() => showDelegated ? rows : rows.filter(row => showSession(row, pins, false)),
    [rows, pins, showDelegated]);
  const [expanded, setExpanded] = useState(new Map<string, boolean>());
  const setProjectExpanded = useCallback((project: string, open: boolean) => {
    setExpanded(current => new Map(current).set(project, open));
  }, []);
  const terms = useMemo(() => search.toLocaleLowerCase().trim().split(/\s+/).filter(Boolean), [search]);
  const searching = terms.length > 0;
  const active = rows.find(row => row.id === id);
  const selectedProject = id === null ? newProject : active?.project?.trim();
  const groups = useMemo(() => {
    const groups = groupSessions(rows, terms, pins, showDelegated);
    for (const row of groups.pinned) {
      const project = row.project?.trim();
      if (project && !groups.projects.has(project)) groups.projects.set(project, []);
    }
    for (const project of projectNames) {
      if (groups.projects.has(project)) continue;
      const name = project.toLocaleLowerCase();
      if (terms.every(term => name.includes(term))) groups.projects.set(project, []);
    }
    return groups;
  }, [rows, terms, pins, projectNames, showDelegated]);
  const sections = useMemo(() => {
    const result = sessionSections(groups, searching, expanded, id);
    if (selectedProject) {
      const selected = result.projects.find(entry => entry.project === selectedProject);
      if (selected && !selected.active) {
        selected.active = true;
        selected.open = searching || (expanded.get(selectedProject) ?? true);
      }
    }
    if (projectPins?.size) {
      result.projects.sort((a, b) => Number(projectPins.has(b.project)) - Number(projectPins.has(a.project)));
    }
    return result;
  }, [groups, searching, expanded, id, projectPins, selectedProject]);

  const showPicker = useCallback(() => setPicker(true), []);
  const mobileWeb = compact && !window.omgui.webAccess;
  const inbox = useMemo(() => mobileWeb ? historyRows.filter(row => row.waiting) : noRows, [mobileWeb, historyRows]);

  const otherDialogOpen = Boolean(picker || projectsOpen || inboxOpen || tileAuthor || shortcutsOpen || templateName !== undefined);
  const dialogOpen = Boolean(page) || otherDialogOpen;

  const workbench = useRef<TileWorkbenchCommands>(null);
  const newInProject = useCallback((project: string) => {
    if (!compact) workbench.current?.openTile('chat');
    select(null, project);
  }, [compact, select]);
  const activeProfile = useProfiles().snapshot?.active ?? null;
  useEffect(() => {
    const reload = () => void profilesStore().refresh();
    reload();
    window.addEventListener('focus', reload);
    return () => window.removeEventListener('focus', reload);
  }, []);
  const applyProfileLayout = useCallback((layout: ProfileLayout) => {
    workbench.current?.applyLayout(profileLayoutToElectronLayout(layout));
  }, []);
  const currentProfileLayout = useCallback(() => {
    const layout = workbench.current?.getLayout();
    return layout && electronLayoutToProfileLayout(layout);
  }, []);
  // Save an edited outgoing layout before switching. Leave untouched layouts alone
  // so unsupported windows and unknown tabs survive.
  const switchProfile = useCallback(async (slug: string) => {
    if (profilesStore().getState().snapshot?.activeSlug === slug) return;
    const outgoing = profileLayoutForSave(
      workbench.current?.getLayout(),
      workbench.current?.isLayoutDirty() ?? false,
    );
    if (outgoing) await window.omgui.profilesSaveLayout(outgoing);
    const next = await window.omgui.profilesSwitch(slug);
    profilesStore().set(next);
    refreshTheme();
    if (next.active) applyProfileLayout(next.active.layout);
  }, [applyProfileLayout]);

  const runWorkspaceCommand = useCallback((command: WorkspaceShortcutId) => {
    switch (command) {
      case 'composer.focus':
        changePage(null, () => {
          if (composerEditor.current?.checkVisibility({visibilityProperty: true})) focusEditor();
        });
        break;
      case 'session.new':
        select(null);
        break;
      case 'session.next': {
        const next = nextVisibleSession(sections, id);
        if (next !== undefined) select(next);
        break;
      }
      case 'session.previous': {
        const previous = previousVisibleSession(sections, id);
        if (previous !== undefined) select(previous);
        break;
      }
      case 'session.first': {
        const first = firstVisibleSession(sections, id);
        if (first !== undefined) select(first);
        break;
      }
      case 'project.next': {
        const next = stepProjectSession(sections, id, true);
        if (next !== undefined) select(next);
        break;
      }
      case 'project.previous': {
        const previous = stepProjectSession(sections, id, false);
        if (previous !== undefined) select(previous);
        break;
      }
      case 'sidebar.search':
        if (compact) showPicker();
        else setRevealSidebarRequest(request => request + 1);
        setSearchFocusRequest(request => request + 1);
        break;
      case 'keymap.show':
        setShortcutsOpen(true);
        break;
    }
  }, [changePage, compact, focusEditor, id, sections, select, showPicker]);

  const actionHost = useRef<Omit<RendererActionHost, 'notify' | 'runShell'>>(null!);
  const [actionSession] = useState(createActionSession);
  const getActionHost = useCallback(() => actionHost.current, []);
  const buttonContext = useCallback((): ProfileButtonContext => buildButtonContext({
    session: id,
    busy: Boolean(operations.get(id)?.send || operations.get(id)?.interrupt),
    project: selectedProject ?? null,
    profile: activeProfile?.slug ?? '',
    theme: activeThemeId(),
    layout: workbench.current?.getLayout(),
    draft: drafts.getSnapshot(id).draft.text,
  }), [activeProfile, drafts, id, operations, selectedProject]);
  const {run: runButton, dialog: buttonDialog} = useButtonRunner(getActionHost, activeProfile?.slug ?? null, buttonContext);
  const buttonShortcutState = useMemo(
    () => buttonShortcuts(activeProfile?.buttons ?? [], navigator.platform, activeProfile?.origin),
    [activeProfile],
  );
  const buttonBindings = buttonShortcutState.bindings;
  const topbarButtons = useMemo(() => activeProfile ? placedButtons(activeProfile.bars, activeProfile.buttons, 'topbar') : [], [activeProfile]);
  const composerButtons = useMemo(() => activeProfile ? placedButtons(activeProfile.bars, activeProfile.buttons, 'composer') : [], [activeProfile]);

  // The workbench dispatches built-in shortcuts; profile button chords only fill in what they leave free.
  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      const options = {platform: navigator.platform, dialogOpen};
      if (matchShortcut(event, options)) return;
      const button = matchCustomShortcut(event, buttonBindings, options);
      if (!button) return;
      event.preventDefault();
      runButton(button);
    }
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [buttonBindings, dialogOpen, runButton]);

  const harness = harnesses?.find(row => row.id === preferredHarness && row.unavailableReason === null)?.id
    ?? harnesses?.find(row => row.unavailableReason === null)?.id ?? '';
  const operation = operations.get(id);

  const patchOperation = useCallback((session: SessionKey, update: (current: OperationState) => OperationState) => {
    setOperations(current => new Map(current).set(session, update(current.get(session) ?? {})));
  }, []);

  const updateQueue = useCallback((session: string, change?: (queue: Map<string, QueuedSubmission>) => void) => {
    const current = pendingDeliveries.current;
    if (!change && !current.has(session)) return;
    const next = new Map(current);
    if (change) {
      const queue = new Map(current.get(session));
      change(queue);
      if (queue.size) next.set(session, queue);
      else next.delete(session);
    } else {
      next.delete(session);
    }
    pendingDeliveries.current = next;
    setQueued(next);
  }, []);

  const withdrawQueued = useCallback(async (session: string, rowId: string, action: QueuedAction) => {
    const item = pendingDeliveries.current.get(session)?.get(rowId);
    if (!item || item.withdrawal) return;
    const withdrawing = {...item, withdrawal: {action, navigation: navigation.current}};
    updateQueue(session, queue => queue.set(rowId, withdrawing));
    drafts.setError(session, undefined);
    try {
      await window.omgui.withdrawQueuedMessage(session, item.receipt);
    } catch (error) {
      if (pendingDeliveries.current.get(session)?.get(rowId) === withdrawing) {
        updateQueue(session, queue => queue.set(rowId, item));
      }
      drafts.setError(session, explain(`Could not ${action} the queued message.`, error));
      patchOperation(session, current => ({
        ...current, revision: (current.revision ?? 0) + 1,
      }));
    }
  }, [drafts, patchOperation, updateQueue]);

  const updateDraft = useCallback((session: SessionKey, draft: Draft) => {
    didSelectInitial.current = true;
    drafts.setDraft(session, draft);
  }, [drafts]);

  const invalidate = useCallback((session: string) => {
    patchOperation(session, current => ({...current, revision: (current.revision ?? 0) + 1}));
  }, [patchOperation]);

  const interruptSession = useCallback(async (session: string) => {
    drafts.setError(session, undefined);
    patchOperation(session, current => ({...current, interrupt: true}));
    try {
      await window.omgui.interrupt(session);
    } catch (error) {
      drafts.setError(session, explain('Could not interrupt the session.', error));
    } finally {
      patchOperation(session, current => ({...current, interrupt: false, revision: (current.revision ?? 0) + 1}));
      invalidateHistory();
    }
  }, [drafts, patchOperation, invalidateHistory]);

  const reconnectSession = useCallback(async (session: string) => {
    drafts.setError(session, undefined);
    patchOperation(session, current => ({...current, reconnect: true, sendFeedback: undefined}));
    try {
      await window.omgui.reconnectSession(session);
    } catch (error) {
      drafts.setError(session, explain('Could not reconnect the session.', error));
    } finally {
      patchOperation(session, current => ({...current, reconnect: false, revision: (current.revision ?? 0) + 1}));
      invalidateHistory();
    }
  }, [drafts, patchOperation, invalidateHistory]);

  const clearOutgoing = useCallback((session: string, delivered: Outgoing[]) => {
    patchOperation(session, current => current.outgoing === delivered ? {...current, outgoing: undefined} : current);
  }, [patchOperation]);

  const finishDelivery = useCallback((session: string, submitted: Draft, result: DeliveryOutcome, outgoing: Outgoing, wasQueued = false) => {
    let feedback: SendFeedback | undefined;
    switch (result.state) {
      case 'rejected':
        drafts.restore(session, submitted);
        feedback = {failed: true, message: `Message not sent. ${result.message} Your draft was restored.`};
        break;
      case 'unconfirmed':
        feedback = {failed: true, message: `Could not confirm delivery. ${result.message} Check the conversation before sending again.`};
        break;
      case 'accepted':
      case 'withdrawn':
        break;
    }
    patchOperation(session, current => ({
      ...current, revision: (current.revision ?? 0) + 1,
      outgoing: result.state === 'accepted'
        ? current.outgoing?.map(item => item === outgoing ? {...item, accepted: true} : item)
        : current.outgoing?.filter(item => item !== outgoing),
      ...(wasQueued ? {deliveryFailure: feedback ?? current.deliveryFailure} : {send: false, sendFeedback: feedback}),
    }));
    invalidateHistory();
  }, [drafts, patchOperation, invalidateHistory]);

  const send = useCallback(async (session: string, submitted: Draft, mode?: BusySendMode, turn?: string) => {
    if (sendingSessions.has(session) || !hasDraftContent(submitted)) return;
    sendingSessions.add(session);
    const snapshot = transcripts.getSnapshot();
    const outgoing = outgoingMessage(submitted, snapshot.id === session ? snapshot.data?.messages : undefined);
    patchOperation(session, current => ({...current, send: true, sendFeedback: undefined, deliveryFailure: undefined,
      outgoing: [...current.outgoing ?? [], outgoing]}));
    drafts.take(session, submitted);
    const result = await deliverDraft(session, submitted, mode, turn);
    const active = sendingSessions.delete(session);
    if (result.state !== 'queued') {
      if (active) finishDelivery(session, submitted, result, outgoing);
      return;
    }
    const {receipt, rowId} = result;
    const delivery = window.omgui.awaitDelivery(session, receipt).catch((error): DeliveryOutcome => ({
      state: 'unconfirmed', message: explain('The delivery receipt was lost.', error),
    }));
    if (!active) return;
    updateQueue(session, queue => queue.set(rowId, {receipt, draft: submitted}));
    const waiting = {...outgoing, queueId: rowId};
    patchOperation(session, current => ({...current, send: false, revision: (current.revision ?? 0) + 1,
      outgoing: current.outgoing?.map(item => item === outgoing ? waiting : item)}));
    invalidateHistory();
    const outcome = await delivery;
    const item = pendingDeliveries.current.get(session)?.get(rowId);
    if (!item) return;
    updateQueue(session, queue => queue.delete(rowId));
    if (outcome.state === 'withdrawn' && item.withdrawal?.action === 'edit') {
      drafts.restore(session, item.draft);
      if (navigation.current === item.withdrawal.navigation) focusEditor();
    }
    finishDelivery(session, item.draft, outcome, waiting, true);
  }, [sendingSessions, transcripts, patchOperation, drafts, finishDelivery, updateQueue, invalidateHistory, focusEditor]);

  const start = useCallback(async (sendDraft: boolean) => {
    if (!harness || launching.current) return;
    const {draft} = drafts.getSnapshot(null);
    if (sendDraft && !hasDraftContent(draft)) return;
    launching.current = true;
    didSelectInitial.current = true;
    const request = navigation.current;
    const submitted = sendDraft ? draft : undefined;
    if (submitted) drafts.take(null, submitted);
    drafts.setError(null, undefined);
    const outgoing = submitted ? [outgoingMessage(submitted)] : undefined;
    patchOperation(null, current => ({...current, outgoing, sendFeedback: undefined}));
    setStarting(true);
    try {
      const choices = sessionLaunchChoices(harness, newProject);
      const result = await window.omgui.startSession(harness, choices, newProject);
      const stillHere = navigation.current === request;
      if (result.status !== 'started') {
        if (submitted) drafts.restore(null, submitted);
        if (result.status === 'project-repaired') {
          setProjectsRevision(value => value + 1);
          void loadProjects();
          if (stillHere && newProject) {
            setDraftWorkspace({project: newProject, folder: {folder: result.folder, available: true}});
          }
        }
        if (stillHere) {
          const message = result.status === 'project-repaired'
            ? 'Project folder updated. Review the new folder, then start or send again.'
            : submitted ? 'Session not started. Your message remains in the draft.' : 'Session not started.';
          patchOperation(null, current => ({...current, sendFeedback: {message}}));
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
      if (submitted) {
        drafts.restore(null, submitted);
        patchOperation(null, current => ({...current, sendFeedback: {failed: true,
          message: explain('Session did not start. Your message was not sent.', error)}}));
      } else {
        drafts.setError(null, explain('Could not start the session.', error));
      }
      if (navigation.current === request) focusEditor();
    } finally {
      launching.current = false;
      patchOperation(null, current => ({...current, outgoing: undefined}));
      setStarting(false);
    }
  }, [harness, drafts, patchOperation, newProject, focusEditor, select, invalidateHistory, loadProjects, send]);

  const pinSession = useCallback((session: string, pinned: boolean) => changePin('session', session, pinned), [changePin]);
  const pinProject = useCallback((project: string, pinned: boolean) => changePin('project', project, pinned), [changePin]);
  const projectChanged = useCallback((project: string, renamedTo?: string) => {
    setExpanded(current => {
      const wasOpen = current.get(project);
      if (wasOpen === undefined) return current;
      const next = new Map(current);
      next.delete(project);
      if (renamedTo) next.set(renamedTo, wasOpen);
      return next;
    });
    setNewProject(current => current === project ? renamedTo : current);
    setCreated(current => current?.project?.trim() === project ? {...current, project: renamedTo ?? null} : current);
    invalidateHistory();
    void loadPins();
    void loadProjects();
    setProjectsRevision(value => value + 1);
  }, [invalidateHistory, loadPins, loadProjects]);

  const clearSession = useCallback((session: string) => {
    sendingSessions.delete(session);
    updateQueue(session);
    setOperations(current => {
      const next = new Map(current);
      next.delete(session);
      return next;
    });
    setCreated(current => current?.id === session ? undefined : current);
    setPins(current => {
      if (!current?.has(session)) return current;
      const next = new Set(current);
      next.delete(session);
      return next;
    });
    drafts.clear(session);
    if (selection.current === session) select(null);
    sessionChanges.publish({resync: false, changed: [], removed: [session]});
  }, [sendingSessions, updateQueue, drafts, select, sessionChanges]);

  const sessionForked = useCallback((session: string) => {
    select(session);
    invalidateHistory();
  }, [select, invalidateHistory]);

  const sessionChanged = useCallback((kind: 'rename' | 'move' | 'delete', session: string) => {
    if (kind === 'delete') {
      remove(session);
      clearSession(session);
    } else {
      invalidateHistory();
    }
    if (kind !== 'rename') void loadProjects();
    setProjectsRevision(value => value + 1);
  }, [remove, clearSession, invalidateHistory, loadProjects]);

  useEffect(() => {
    if (history.status !== 'ready') return;
    if (created && history.rows.some(row => row.id === created.id)) {
      setCreated(current => current === created ? undefined : current);
    }
    // A feed removal is only a hint. Deselect only after a successful full
    // read confirms that the previously listed selection vanished.
    if (id && history.rows.some(row => row.id === id)) listedSelection.current = id;
    else if (id && listedSelection.current === id) {
      listedSelection.current = null;
      if (selection.current === id) select(null);
      sessionChanges.publish({resync: false, changed: [], removed: [id]});
    } else {
      listedSelection.current = null;
    }
  }, [history, created, id, select, sessionChanges]);

  const openRules = useCallback(() => {
    changePage({name: 'Configs', rules: {
      harness: id ? active?.harness : harness,
      project: selectedProject,
      remote: id?.startsWith('peer:') ?? false,
    }});
  }, [changePage, id, active?.harness, harness, selectedProject]);
  const chooseHarness = useCallback((choice: string) => { didSelectInitial.current = true; setHarness(choice); }, []);
  const retryHarnesses = useCallback(() => requestHarnesses(request => request + 1), []);
  const sendCurrent = useCallback((mode?: BusySendMode, turn?: string) => {
    if (id) void send(id, drafts.getSnapshot(id).draft, mode, turn);
  }, [id, drafts, send]);
  const sendBlocked = useCallback((reason?: string) => {
    patchOperation(id, current => ({...current, deliveryFailure: undefined,
      sendFeedback: reason ? {failed: true, message: `Message not sent. ${reason} Your draft is unchanged.`} : undefined}));
  }, [id, patchOperation]);
  const reconnect = useCallback(() => { if (id) void reconnectSession(id); }, [id, reconnectSession]);
  const interrupt = useCallback(() => { if (id) void interruptSession(id); }, [id, interruptSession]);
  const answer = useCallback(async (decision: string, values: string[], reason: string) => {
    if (!id) return;
    await window.omgui.answer(id, decision, values, reason);
    invalidate(id);
    invalidateHistory();
  }, [id, invalidate, invalidateHistory]);

  // Profile buttons run through the same renderer actions as the workspace's own controls.
  actionHost.current = {
    beginButtonRun: actionSession.begin,
    endButtonRun: actionSession.end,
    openTile: tile => workbench.current?.openTile(tile),
    closeTile: tile => workbench.current?.closeTile(tile),
    focusTile: tile => { workbench.current?.focusTile(tile); },
    closeActiveTile: () => workbench.current?.closeActiveTile(),
    maximizeActivePane: () => workbench.current?.maximizeActivePane(),
    resetLayout: () => workbench.current?.resetLayout(),
    runLayoutCommand: command => workbench.current?.runLayoutCommand(command),
    newSession: () => {
      actionSession.move(null);
      runWorkspaceCommand('session.new');
    },
    stepSession: direction => {
      const current = actionSession.resolve(id);
      const destination = direction === 'next' ? nextVisibleSession(sections, current) : previousVisibleSession(sections, current);
      actionSession.move(destination);
      if (destination !== undefined) select(destination);
    },
    stepProject: direction => {
      const destination = stepProjectSession(sections, actionSession.resolve(id), direction === 'next');
      actionSession.move(destination);
      if (destination !== undefined) select(destination);
    },
    interruptSession: async () => {
      const session = actionSession.resolve(id);
      if (!session) throw new Error('No active session to interrupt.');
      await interruptSession(session);
    },
    focusComposer: focusEditor,
    focusSidebarSearch: () => runWorkspaceCommand('sidebar.search'),
    toggleSessionPin: async () => {
      const session = actionSession.resolve(id);
      if (!session) throw new Error('No active session to pin.');
      await changePin('session', session, !pins?.has(session));
    },
    showKeymap: () => runWorkspaceCommand('keymap.show'),
    openPage,
    insertDraft: text => {
      if (!text) return;
      const session = actionSession.resolve(id);
      const {draft} = drafts.getSnapshot(session);
      updateDraft(session, changeDraftText(draft, draft.text + text));
      focusEditor();
    },
    sendPrompt: async text => {
      const session = await actionSession.promptTarget(id, () => {
        if (hasDraftContent(drafts.getSnapshot(null).draft)) throw new Error('Send or clear the new session draft first.');
        return start(false);
      });
      await send(session, {...emptyDraft, text});
    },
    selectTheme: theme => editTheme({kind: 'select', id: theme}),
    setThemeOverride: (key, value) => editTheme({kind: 'override', key, value}),
    switchProfile,
    copyText: text => navigator.clipboard.writeText(text),
  };

  const sidebarProps = {
    history, sections, search, searching, onSearch: setSearch, onSetProjectExpanded: setProjectExpanded,
    hasDelegated, showDelegated, onShowDelegated: setShowDelegated,
    selection: id, newSessionIcon, searchFocusRequest,
    pins, pinError, projectPins, onRetryPins: loadPins,
    projectListError, onRetryProjects: loadProjects,
    onPin: pinSession, onPinProject: pinProject, onNewInProject: newInProject,
    onProjectChanged: projectChanged, onSessionChanged: sessionChanged,
    onSelect: select,
    onRetry: refreshHistory,
    onOpenPage: openPage,
  };

  const conversationOptions = {
    id,
    title: active ? sessionTitle(active) : id ? 'Session' : 'New session',
    project: id === null ? newProject : active?.project,
    harness: id ? active?.harness : harness,
    openRules,
    openChildSession: select,
    onControlAccess: setControlAccess,
    waiting: active?.waiting ?? false,
    drafts,
    updateDraft,
    focusRequest,
    editor: composerEditor,
    revision: operation?.revision ?? 0,
    sending: operation?.send ?? false,
    transcripts, outgoing: operation?.outgoing, clearOutgoing,
    interrupting: operation?.interrupt ?? false,
    reconnecting: operation?.reconnect ?? false,
    sendFeedback: operation?.deliveryFailure ?? operation?.sendFeedback,
    newSession: {
      harness, harnesses, loadFailed, starting, chooseHarness, retryHarnesses, start,
      openProjects: () => setProjectsOpen(true),
      workspace: draftWorkspace && draftWorkspace.project === newProject ? draftWorkspace.folder ?? null : undefined,
      workspaceRevision: newProject ? projectsRevision : undefined,
    },
    busyMessageMode,
    send: sendCurrent,
    queued: id ? queued.get(id) : undefined,
    withdrawQueued,
    sendBlocked, reconnect, interrupt, answer,
    commandSearch: <Button label="Command palette" tooltip="Command palette" variant="ghost" size="sm" isIconOnly
      icon={<ComposerIcon name="search" />}
      onClick={event => workbench.current?.openCommandPalette(event.currentTarget.ownerDocument)} />,
    composerControls: <ProfileButtonBar label="Composer buttons" buttons={composerButtons} run={runButton} />,
    topbarControls: <ProfileButtonBar label="Topbar buttons" buttons={topbarButtons} run={runButton} />,
    compactNav: compact && (
      <HStack className="compact-navigation" gap={1} vAlign="center">
        {!mobileWeb && <Button label="Sessions" size="sm" variant="ghost" icon={<Icon icon="viewColumns" size="sm" />} onClick={showPicker} />}
        <Button label="Manage tiles" tooltip="Manage tiles" size="sm" variant="ghost" isIconOnly
          icon={manageTilesIcon} onClick={() => showTileAuthor()} />
        <Dialog ref={sessionsPicker} aria-label="Sessions" isOpen={picker} onOpenChange={setPicker} width="min(90vw, 23rem)" maxHeight="min(75dvh, 38rem)" padding={0}>
          <Sidebar {...sidebarProps} onClose={closePicker} />
        </Dialog>
      </HStack>
    ),
    compactNew: compact && (
      <Button label="New session" tooltip="New session" size="sm" variant="ghost" isIconOnly
        icon={newSessionIcon}
        onClick={newSession} />
    ),
  };

  const projectsProps = {
    projectPins, revision: projectsRevision, onPinProject: pinProject,
    onSelectSession: select, onNewInProject: newInProject, onProjectChanged: projectChanged,
  };
  const workbenchView = (
      <TileWorkbench compact={compact} definitions={tileCatalog.definitions} unavailable={tileCatalog.unavailable}
        initialSessionReady={selectedId !== undefined || history.status === 'error'} commandsRef={workbench}
        revealSidebarRequest={revealSidebarRequest} dialogOpen={dialogOpen}
        workspacePage={workspacePage} workspaceDialogOpen={otherDialogOpen} runWorkspaceCommand={runWorkspaceCommand}
        openTemplates={() => setTemplateName('')}
        sessionsPicker={projectsOpen || tileAuthor || shortcutsOpen ? undefined : sessionsPicker}
        composerActions={composerActions}
        author={{status: tileCatalog.status, open: showTileAuthor, retry: retryTiles}}
        renderTile={(tile, visible, detached) => tile === 'sidebar' ? <Sidebar {...sidebarProps} />
          : tile === 'notes' ? <NotesPanel project={active?.project ?? null} closeRequest={notesCloseRequest} />
          : tile === 'usage' ? visible.has(tile) && <section className="standalone-usage" aria-label="Usage"><UsagePanel session={id} revision={operation?.revision} /></section>
          : tile === 'process-manager' ? <ProcessManagerTile isVisible={visible.has(tile)} isDetached={detached} />
          : tile === 'surfaces' ? <SurfacesTile sessionId={id} isVisible={visible.has(tile)} isDetached={detached} />
          : tile === 'screen.updates' ? <section className="standalone-updates" aria-label="Updates"><UpdatesPanel /></section>
          : tile === 'appearance' ? <section className="standalone-appearance" aria-label="Appearance"><AppearanceSettings /></section>
          : tile === 'screen.models' ? <ModelsScreen session={id} isDetached={detached} visible={visible.has(tile)}
              project={newProject}
              harness={id ? active?.harness ?? null : harness}
              onOpenAccounts={() => changePage({name: 'Settings', accounts: true})} />
          : tile === 'screen.agents' ? <AgentDefinitionsScreen session={id} visible={visible.has(tile)} />
          : tile === 'screen.workflows' ? <WorkflowsScreen session={id} visible={visible.has(tile)}
              project={newProject}
              harness={id ? active?.harness ?? null : harness} />
          : tile === 'screen.sessions' ? (
            <SessionsScreen
              history={history}
              rows={visibleRows}
              hasDelegated={hasDelegated}
              showDelegated={showDelegated}
              onShowDelegated={setShowDelegated}
              pins={pins}
              activeSessionId={id}
              onSelectSession={select}
              onNewSession={newSession}
              onPinSession={pinSession}
              onSessionChanged={sessionChanged}
              onRefresh={refreshHistory}
            />
          )
          : tile === 'screen.projects' ? <ProjectsScreen {...projectsProps} />
          : tile === 'jam' || tile === 'jam.board' || tile === 'jam.graph'
            ? visible.has(tile) && <JamPanel tile={tile} sessionId={id} />
          : tile === 'agents'
            ? <LiveAgentsPanel sessionId={id} shown={visible.has(tile)} onSelectSession={select} />
          : tile === 'jobs'
            ? <BackgroundJobsPanel sessionId={id} shown={visible.has(tile)} />
          : tile === 'session'
            ? (
              <SessionTreePanel
                sessionId={id}
                shown={visible.has(tile)}
                onSelectSession={select}
                onForked={sessionForked}
                onRewound={(rewoundSessionId, result) => {
                  if (result.draft) {
                    if (result.status === 'recovery') {
                      updateDraft(null, {...emptyDraft, text: result.draft});
                      select(null, active?.project ?? undefined);
                    } else {
                      updateDraft(rewoundSessionId, {...emptyDraft, text: result.draft});
                      invalidate(rewoundSessionId);
                      focusEditor();
                    }
                  } else {
                    invalidate(rewoundSessionId);
                  }
                  invalidateHistory();
                }}
              />
            )
          : tile === 'btw'
            ? <SideQuestionsPanel sessionId={id} shown={visible.has(tile)} />
          : tile === 'harnesses'
            ? <HarnessesPanel shown={visible.has(tile)} />
          : tile === 'profiles'
            ? (
              <ProfilesPanel
                shown={visible.has(tile)}
                switchProfile={switchProfile}
                applyLayout={applyProfileLayout}
                currentLayout={currentProfileLayout}
                openTile={target => workbench.current?.openTile(target)}
                openTemplates={name => { window.focus(); setTemplateName(name); }}
                toggleLayoutLock={() => workbench.current?.runLayoutCommand('layout.lock.toggle')}
              />
            )
          : tile === 'buttons'
            ? <ButtonsPanel shown={visible.has(tile)} run={runButton} />
          : tile === 'peers'
            ? <PeersTile screen={false} shown={visible.has(tile)} onSessionForked={sessionForked} />
          : tile === 'screen.peers'
            ? <PeersTile screen shown={visible.has(tile)} onSessionForked={sessionForked} />
          : tile === 'remote-shell'
            ? <RemoteShellPanel shown={visible.has(tile)} />
          : tile === 'tools'
            ? <section className="standalone-tools" aria-label="Tools"><ToolsPanel shown={visible.has(tile)} detached={detached} /></section>
          : tile === 'sandbox'
            ? <section className="standalone-sandbox tools-panel" aria-label="Sandbox"><SandboxPanel shown={visible.has(tile)} detached={detached} /></section>
          : tile === 'files' || tile === 'terminal' || tile === 'diff'
            ? visible.has(tile) && <ProjectTool tile={tile} active={active} detached={detached} projectsRevision={projectsRevision} />
          : <ConversationTile tile={tile} visible={visible} detached={detached} />}
        renderUserTile={(instance, definition) =>
          <UserTileBody instance={instance} definition={definition} session={id} revision={operation?.revision} />} />
  );
  return (
    <div className="workspace" data-mobile-nav={mobileWeb || undefined}>
      <ConversationTilesProvider options={conversationOptions} changes={sessionChanges}>
        {workbenchView}
      </ConversationTilesProvider>
      {mobileWeb && <MobileNav inbox={inbox} inboxOpen={inboxOpen}
        onProjects={() => setProjectsOpen(true)} onChat={showPicker}
        onInbox={() => setInboxOpen(true)} onSettings={() => openPage('Settings')}
        onInboxOpenChange={setInboxOpen}
        onSelect={session => { setInboxOpen(false); select(session); }} />}
      {page && (page.name === 'Settings' || page.name === 'Configs' ? (
        <Dialog ref={workspacePage} aria-label={page.name} className="preferences-dialog" isOpen width="min(92dvw, 64rem)" maxHeight="85dvh" padding={0}
          onOpenChange={open => { if (!open) changePage(null); }}>
          <DialogHeader title={page.name} hasDivider className="preferences-dialog-header"
            onOpenChange={open => { if (!open) changePage(null); }} />
          <PreferencesPanel key={page.accounts ? 'Accounts' : page.rules ? 'Rules' : page.name}
            page={page.name} initialConfig={page.rules ? 'Rules' : undefined}
            chatRules={page.rules}
            initialSettings={page.accounts ? 'Accounts' : undefined} leaveRef={settingsLeave} />
        </Dialog>
      ) : (
        <Dialog ref={workspacePage} aria-label={page.name} isOpen width="min(90vw, 48rem)" maxHeight="85dvh"
          onOpenChange={open => { if (!open) setPage(null); }}>
          <div className="page-dialog-body">
            {page.name === 'Usage' ? <UsagePanel selection={page.selection} session={id} revision={operation?.revision} /> : <UpdatesPanel />}
          </div>
          <Button label="Close" size="sm" variant="secondary" onClick={() => setPage(null)} />
        </Dialog>
      ))}
      {templateName !== undefined && <LayoutTemplates initialName={templateName} switchProfile={switchProfile}
        onClose={() => setTemplateName(undefined)} />}
      {projectsOpen && <Dialog aria-label="Projects" isOpen width="min(92dvw, 56rem)" maxHeight="85dvh" padding={0}
        onOpenChange={setProjectsOpen}>
        <DialogHeader title="Projects" hasDivider className="preferences-dialog-header" onOpenChange={setProjectsOpen} />
        <ProjectsScreen {...projectsProps}
          onNewInProject={project => { setProjectsOpen(false); newInProject(project); }}
          onSelectSession={session => { setProjectsOpen(false); select(session); }} />
      </Dialog>}
      {shortcutsOpen && <Dialog aria-label="Keyboard shortcuts" isOpen width="min(90vw, 34rem)" maxHeight="85dvh"
        onOpenChange={open => { if (!open) setShortcutsOpen(false); }}>
        <DialogHeader title="Keyboard shortcuts" onOpenChange={setShortcutsOpen} />
        <VStack className="page-dialog-body" gap={3}>
          <List edge="flush" density="compact" hasDividers>
            {KEYMAP.map(entry => (
              <ListItem key={entry.id} label={entry.label}
                endContent={<Text type="code" color="secondary">{formatShortcut(entry.keys, navigator.platform)}</Text>} />
            ))}
          </List>
          {buttonBindings.length > 0 && (
            <VStack gap={1}>
              <Heading level={3}>Profile buttons</Heading>
              <List edge="flush" density="compact" hasDividers>
                {buttonBindings.map(binding => (
                  <ListItem key={binding.value.id} label={`Button: ${binding.value.label}`}
                    description={binding.eligibility.summary}
                    endContent={<Text type="code" color="secondary">
                      {formatShortcut(binding.keys, navigator.platform)}
                    </Text>} />
                ))}
              </List>
            </VStack>
          )}
          {buttonShortcutState.notices.map(notice => (
            <Text key={notice} type="supporting" color="secondary">{notice}</Text>
          ))}
        </VStack>
        <HStack hAlign="end">
          <Button label="Close" size="sm" variant="secondary" onClick={() => setShortcutsOpen(false)} />
        </HStack>
      </Dialog>}
      {tileAuthor && <UserTileAuthor definitions={tileCatalog.definitions} unavailable={tileCatalog.unavailable} catalogNotices={tileCatalog.notices}
        initial={tileAuthor.initial} onChanged={reloadTiles} onClose={() => setTileAuthor(undefined)} />}
      {buttonDialog}
    </div>
  );
}
