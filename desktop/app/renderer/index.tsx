// Copyright (c) Meta Platforms, Inc. and affiliates.

import type {HostApi, WorkspaceApi, SessionRow} from '../shared/api';
import type {ComposerApi} from '../../features/composer/shared/api';
import type {TranscriptApi} from '../../features/transcript/shared/api';
import type {ProjectsApi, ProjectWorkspace} from '../../features/projects/shared/api';
import type {UserTilesApi, UserTileCatalog} from '../../features/user-tiles/shared/api';
import type {NotesApi} from '../../features/notes/shared/api';
import {rendererClient} from '../../ui/client';
import {useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore} from 'react';
import '@astryxdesign/core/reset.css';
import '@astryxdesign/core/astryx.css';
import '@astryxdesign/theme-neutral/fonts.css';
import '@astryxdesign/theme-neutral/theme.css';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {PlusIcon} from '../../ui/SidebarIcons';
import {Heading, Text} from '@astryxdesign/core/Text';
import {ProjectFileLink, FilesPanel} from '../../features/files/renderer/wiring';
import {TerminalView, TerminalPanel} from '../../features/terminal/renderer/wiring';
import {DiffPanel} from '../../features/diff/renderer/wiring';
import {JamProgramReviews, JamPanel} from '../../features/jam/renderer/wiring';
import {BackgroundJobsPanel, LiveAgentsPanel, SideQuestionsPanel, HarnessesPanel, SessionTreePanel, SessionActivityPanel} from '../../features/session-activity/renderer/wiring';
import {
  ConversationTile, ConversationTilesProvider, type ActivityChatJump,
} from '../../features/chat/renderer/wiring';
import {ComposerIcon} from '../../ui/ComposerIcons';
import type {SessionActionResult, VoiceSignal} from '../../features/composer/renderer/api';
import {
  Composer, ComposerContext, Elapsed, NewSessionControls, PendingMessage, changeDraftText, type Draft,
  createDraftStore, createSessionOperations, emptyDraft, useDraftLaunch,
} from '../../features/composer/renderer/wiring';
import {MessageContent, createTranscriptStore, SelectedTranscript} from '../../features/transcript/renderer/wiring';
import {sessionTitle, type HistoryState, type SessionActionDialogProps} from '../../features/sessions/renderer/api';
import {
  SessionActionDialog, createSessionHistoryLoader, groupSessions, sessionSections, showSession, createSessionChangeFeed, SessionFeed, sessionDestination, SessionsScreen,
} from '../../features/sessions/renderer/wiring';
import {formatShortcut, KEYMAP, matchCustomShortcut, matchShortcut, type WorkspaceShortcutId} from '../../ui/keymap';
import {SheetTitle, MobileHost, MobileNav, MobileChanges, Sidebar, MobileInbox} from '../../features/navigation/renderer/wiring';
import {NotesPanel} from '../../features/notes/renderer/wiring';
import {
  AppearanceSettings, ModelRoles, PreferencesPanel, useDesktopPreferences, type ChatRulesContext,
  type SettingsLeaveGuard,
} from '../../features/preferences/renderer/wiring';
import {ToolPreview, SandboxPanel, ToolsPanel} from '../../features/tools/renderer/wiring';
import type {ComposerControlAccess, SessionControlsProps} from '../../features/session-controls/renderer/api';
import {SessionControls, sessionLaunchChoices, clearSessionLaunchChoices, effortLabel} from '../../features/session-controls/renderer/wiring';
import type {UsageSelection, UsageSummaryProps} from '../../features/usage/renderer/api';
import {UsageSummary, UsagePanel} from '../../features/usage/renderer/wiring';
import {UpdatesButton, UpdatesPanel} from '../../features/updates/renderer/wiring';
import {ProcessManagerTile} from '../../features/process-manager/renderer/wiring';
import {SurfaceReference, PreviewScope, SurfaceGallery, SurfacesTile, ChatSurfaces} from '../../features/surfaces/renderer/wiring';
import {useCompact, useTabletSidebar} from '../../ui/responsive';
import {ProjectActionDialog, ProjectsScreen} from '../../features/projects/renderer/wiring';
import {PeersTile} from '../../features/peers/renderer/wiring';
import {RemoteShellPanel} from '../../features/remote-shell/renderer/wiring';
import {
  TileWorkbench, type TileAuthorStart, type TileRenderers, type TileView, type TileWorkbenchCommands,
  LayoutTemplates, type PickerAction, electronLayoutToProfileLayout, profileLayoutForSave,
  profileLayoutToElectronLayout,
} from '../../features/tiling/renderer/wiring';
import type {ProfileButtonContext, ProfileLayout} from '../../features/profiles/shared/api';
import {ProfilesPanel, placedButtons, activateProfile, editProfile, refreshProfiles, useProfiles} from '../../features/profiles/renderer/wiring';
import {
  ButtonsPanel, ProfileButtonBar, useButtonRunner, buttonShortcuts, type RendererActionHost, buildButtonContext,
  createActionSession,
} from '../../features/buttons/renderer/wiring';
import {ModelsScreen, AgentDefinitionsScreen, WorkflowsScreen} from '../../features/domain-screens/renderer/wiring';
import {UserTileBody, UserTileAuthor} from '../../features/user-tiles/renderer/wiring';
import './workspace.css';
import {ThemeAppearance, activeThemeId, editTheme, refreshTheme} from '../../features/theme/renderer/wiring';

import {AccountsPanel} from '../../features/accounts/renderer/wiring';
import {DecisionCards} from '../../features/decisions/renderer/wiring';
import {FullOutputAction} from '../../features/full-output/renderer/wiring';
import {ImageInspector, ChatImage} from '../../features/images/renderer/wiring';
import {MermaidPreview} from '../../features/mermaid/renderer/wiring';
import {LiveVoice, VoiceHistory} from '../../features/voice/renderer/wiring';
import {WebAppPanel} from '../../features/web/renderer/wiring';
import type {RendererSlots, SidebarPage} from '../shared/slots';
import {registerSlots} from '../composition/slots';

import type {AccountsPanelProps} from '../../features/accounts/renderer/api';
import type {AgentDefinitionsScreenProps} from '../../features/domain-screens/renderer/api';
import type {ChatImageProps, ImageInspectorProps} from '../../features/images/renderer/api';
import type {MermaidPreviewProps} from '../../features/mermaid/renderer/api';
import type {SurfaceGalleryProps, SurfaceReferenceProps} from '../../features/surfaces/renderer/api';
import type {ToolPreviewProps, ToolsPanelProps} from '../../features/tools/renderer/api';
import type {ProjectActionDialogProps} from '../../features/projects/renderer/api';
import type {NotesPanelProps} from '../../features/notes/renderer/api';
import type {DiffPanelProps} from '../../features/diff/renderer/api';
import type {TerminalViewProps} from '../../features/terminal/renderer/api';
import type {ProjectFileLinkProps} from '../../features/files/renderer/api';
import type {UpdatesButtonProps} from '../../features/updates/renderer/api';
import type {ModelRolesProps} from '../../features/preferences/renderer/api';
import type {TranscriptRead} from '../../features/transcript/renderer/api';

const client = rendererClient<HostApi & WorkspaceApi & ComposerApi & TranscriptApi &
  Pick<ProjectsApi, 'projectWorkspace'> & Pick<UserTilesApi, 'userTiles'> &
  Pick<NotesApi, 'onNotesCloseRequested' | 'answerNotesClose' | 'listNoteProjects'>>;

declare module '../shared/slots' {
  interface SlotTypes {
    AccountsPanel: AccountsPanelProps;
    AgentDefinitionsScreen: AgentDefinitionsScreenProps;
    ChatImage: ChatImageProps;
    DiffPanel: DiffPanelProps;
    ImageInspector: ImageInspectorProps;
    MermaidPreview: MermaidPreviewProps;
    ModelRoles: ModelRolesProps;
    NotesPanel: NotesPanelProps;
    ProjectActionDialog: ProjectActionDialogProps;
    ProjectFileLink: ProjectFileLinkProps;
    SessionActionDialog: SessionActionDialogProps;
    SessionControls: SessionControlsProps;
    SurfaceGallery: SurfaceGalleryProps;
    SurfaceReference: SurfaceReferenceProps;
    TerminalView: TerminalViewProps;
    ToolPreview: ToolPreviewProps;
    ToolsPanel: ToolsPanelProps;
    UpdatesButton: UpdatesButtonProps;
    UsageSummary: UsageSummaryProps;
    TranscriptRead: TranscriptRead;
    VoiceSignal: VoiceSignal;
  }
}

const slots = {
  AccountsPanel, AgentDefinitionsScreen, ChatImage, Composer, DecisionCards, DiffPanel, Elapsed, NewSessionControls, PendingMessage,
  FullOutputAction, ImageInspector, JamProgramReviews, LiveVoice, MermaidPreview, MessageContent,
  MobileChanges, MobileHost, MobileNav, ModelRoles, NotesPanel, PreviewScope, ProjectActionDialog, ProjectFileLink,
  SessionActionDialog, SessionControls, SheetTitle, SurfaceGallery, SurfaceReference, TerminalView,
  ThemeAppearance, ToolPreview, ToolsPanel, UpdatesButton, UsageSummary, VoiceHistory, WebAppPanel,
} satisfies RendererSlots;

const WorkspaceSlots = registerSlots(slots);

type SessionKey = string | null;
type TileCatalog = Pick<UserTileCatalog, 'definitions' | 'unavailable' | 'notices'> & {status: 'loading' | 'ready' | 'error'};
const tileRefreshMs = 1_000;
const noRows: SessionRow[] = [];
const newSessionIcon = <Icon icon={PlusIcon} size="sm" />;
const manageTilesIcon = (
  <svg aria-hidden="true" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeLinecap="round" strokeLinejoin="round">
    <path d="M6 4 2 8l4 4m4-8 4 4-4 4" />
  </svg>
);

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

type WorkspacePage = {name: Exclude<SidebarPage, 'Accounts'>; selection?: UsageSelection; rules?: ChatRulesContext; accounts?: boolean};

export function Workspace() {
  return <WorkspaceSlots><WorkspaceContent /></WorkspaceSlots>;
}

function WorkspaceContent() {
  const compact = useCompact();
  const mobileWeb = compact && client().host === 'web';
  const tabletSidebar = useTabletSidebar();
  const phone = mobileWeb && !tabletSidebar;
  const busyMessageMode = useDesktopPreferences();
  const notesCloseRequest = useRef<((id: number) => void) | null>(null);
  useLayoutEffect(() => client().onNotesCloseRequested(id => {
    if (notesCloseRequest.current) notesCloseRequest.current(id);
    else void client().answerNotesClose(id, 'allow');
  }), []);
  const [picker, setPicker] = useState(false);
  const [page, setPage] = useState<WorkspacePage | null>(null);
  const [projectsOpen, setProjectsOpen] = useState(false);
  const [inboxOpen, setInboxOpen] = useState(false);
  const workspacePage = useRef<HTMLDialogElement>(null);
  const sessionsPicker = useRef<HTMLDialogElement>(null);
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
      if (name !== 'Usage') setPicker(false);
    });
  }, [changePage]);
  const [history, setHistory] = useState<HistoryState>({status: 'loading'});
  const [{refresh, invalidate: invalidateHistory, cancel, markSeen, remove}] = useState(() =>
    createSessionHistoryLoader(() => client().listSessions(), setHistory));
  const [sessionChanges] = useState(createSessionChangeFeed);
  const [transcripts] = useState(() => createTranscriptStore(session => client().transcript(session)));
  const [pins, setPins] = useState<Set<string> | null>(null);
  const [projectPins, setProjectPins] = useState<Set<string> | null>(null);
  const [pinError, setPinError] = useState<string | null>(null);
  const [projectNames, setProjectNames] = useState<string[]>([]);
  const [projectListError, setProjectListError] = useState(false);
  const projectListRequest = useRef(0);
  const loadProjects = useCallback(async () => {
    const request = ++projectListRequest.current;
    try {
      const names = await client().listNoteProjects();
      if (request !== projectListRequest.current) return;
      setProjectNames(names);
      setProjectListError(false);
    } catch {
      if (request === projectListRequest.current) setProjectListError(true);
    }
  }, []);
  const loadPins = useCallback(async () => {
    try {
      const [sessions, projects] = await Promise.all([client().listSessionPins(), client().listProjectPins()]);
      setPins(new Set(sessions));
      setProjectPins(new Set(projects));
      setPinError(null);
    } catch {
      setPinError('Could not load pins.');
    }
  }, []);
  useEffect(() => { void loadPins(); }, [loadPins]);
  const changePin = useCallback(async (kind: 'session' | 'project', name: string, pinned: boolean): Promise<SessionActionResult> => {
    try {
      if (kind === 'session') await client().setSessionPinned(name, pinned);
      else await client().setProjectPinned(name, pinned);
      const update = kind === 'session' ? setPins : setProjectPins;
      update(current => {
        const next = new Set(current);
        if (pinned) next.add(name);
        else next.delete(name);
        return next;
      });
      setPinError(null);
      return true;
    } catch {
      const message = `Could not ${pinned ? 'pin' : 'unpin'} the ${kind}.`;
      setPinError(message);
      return message;
    }
  }, []);
  const [created, setCreated] = useState<SessionRow>();
  const [selectedId, setId] = useState<SessionKey>();
  const [activityChatJump, setActivityChatJump] = useState<ActivityChatJump>();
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
        const folder = await client().projectWorkspace(newProject);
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
      const catalog = await client().userTiles(tileRevision.current);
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
    if (client().host === 'web') {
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
  const [operations] = useState(() => createSessionOperations({
    api: client(), drafts, transcripts, navigation, focusEditor, invalidateHistory,
  }));
  const {send, invalidate, control} = operations;
  const operation = useSyncExternalStore(operations.subscribe, () => operations.get(id));

  const activateSession = useCallback((session: SessionKey, project?: string) => {
    didSelectInitial.current = true;
    navigation.current++;
    selection.current = session;
    markSeen(session);
    setId(session);
    setActivityChatJump(undefined);
    setNewProject(project);
    setPicker(false);
  }, [markSeen]);

  const select = useCallback((session: SessionKey, project?: string) => {
    activateSession(session, project);
    if (!mobileWeb) focusEditor();
  }, [activateSession, focusEditor, mobileWeb]);

  const refreshHistory = useCallback(() => { void refresh({background: true}); }, [refresh]);
  const newSession = useCallback(() => select(null), [select]);
  const closePicker = useCallback(() => setPicker(false), []);

  useEffect(() => {
    const unsubscribe = sessionChanges.subscribe(invalidateHistory);
    const disconnect = sessionChanges.connect(listener => client().watchSessionChanges(listener));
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
  }, [invalidateHistory, cancel, loadProjects, loadPins, sessionChanges]);

  useEffect(() => {
    if (didSelectInitial.current || history.status !== 'ready') return;
    didSelectInitial.current = true;
    const initial = history.rows.find(row => !row.delegated);
    if (initial) activateSession(initial.id);
    else setId(null);
  }, [history, activateSession]);

  useEffect(() => {
    if (!compact || tabletSidebar) setPicker(false);
    if (!mobileWeb) setInboxOpen(false);
  }, [compact, mobileWeb, tabletSidebar]);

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
  const inbox = useMemo(() => mobileWeb ? historyRows.filter(row => row.waiting) : noRows, [mobileWeb, historyRows]);

  const [surfaceRequest, setSurfaceRequest] = useState<{session: string; uri: string; overlay: boolean}>();
  const [visibleSurface, setVisibleSurface] = useState<string | null>(null);
  const request = surfaceRequest?.session === id ? surfaceRequest : undefined;
  const otherDialogOpen = Boolean(request?.overlay || picker || projectsOpen || inboxOpen || tileAuthor || shortcutsOpen || templateName !== undefined);
  const dialogOpen = Boolean(page) || otherDialogOpen;

  const workbench = useRef<TileWorkbenchCommands>(null);
  useEffect(() => { setSurfaceRequest(undefined); }, [id]);
  const chatSurfaces = useMemo(() => ({
    session: id, active: visibleSurface,
    reveal(session: string, uri: string) {
      if (selection.current !== session) return;
      setSurfaceRequest({session, uri, overlay: !workbench.current?.openSurfaces()});
    },
  }), [id, visibleSurface]);
  const activitySessions = useMemo(() => visibleRows.map(row => ({
    id: row.id, title: sessionTitle(row), harness: row.harness ?? '',
  })), [visibleRows]);
  const jumpToActivitySource = useCallback((sessionId: string, anchor: string) => {
    if (selection.current !== sessionId) return;
    workbench.current?.openTile('chat');
    setActivityChatJump({sessionId, anchor});
  }, []);
  const newInProject = useCallback((project: string) => {
    if (!compact) workbench.current?.openTile('chat');
    select(null, project);
  }, [compact, select]);
  const activeProfile = useProfiles().snapshot?.active ?? null;
  useEffect(() => {
    const reload = () => void refreshProfiles();
    reload();
    window.addEventListener('focus', reload);
    return () => window.removeEventListener('focus', reload);
  }, []);
  const applyProfileLayout = useCallback((layout: ProfileLayout) => {
    workbench.current?.applyLayout(profileLayoutToElectronLayout(layout));
  }, []);
  const currentProfileLayout = useCallback(() => {
    const layout = workbench.current?.snapshot?.layout;
    return layout && electronLayoutToProfileLayout(layout);
  }, []);
  const switchProfile = useCallback(async (slug: string) => {
    const next = await activateProfile(slug, () => profileLayoutForSave(workbench.current?.snapshot));
    if (!next) return;
    refreshTheme();
    if (next.active) applyProfileLayout(next.active.layout);
  }, [applyProfileLayout]);

  const runWorkspaceCommand = useCallback((command: WorkspaceShortcutId, current = id) => {
    switch (command) {
      case 'composer.focus':
        changePage(null, () => {
          if (composerEditor.current?.checkVisibility({visibilityProperty: true})) focusEditor();
        });
        break;
      case 'sidebar.search':
        if (!compact) setRevealSidebarRequest(request => request + 1);
        else if (!tabletSidebar) showPicker();
        setSearchFocusRequest(request => request + 1);
        break;
      case 'keymap.show':
        setShortcutsOpen(true);
        break;
      case 'session.new':
      case 'session.first':
      case 'session.next':
      case 'session.previous':
      case 'project.next':
      case 'project.previous': {
        const project = current === id || !command.startsWith('project.') ? undefined
          : rows.find(row => row.id === current)?.project?.trim() ?? null;
        const destination = sessionDestination(sections, current, command, project);
        if (destination !== undefined) select(destination);
        return destination;
      }
      default: command satisfies never;
    }
  }, [changePage, compact, focusEditor, id, rows, sections, select, showPicker, tabletSidebar]);

  const actionHost = useRef(createActionHost);
  actionHost.current = createActionHost;
  const getActionHost = useCallback(() => actionHost.current(), []);
  const buttonContext = useCallback((): ProfileButtonContext => buildButtonContext({
    session: id,
    busy: Boolean(operations.get(id)?.send || operations.get(id)?.interrupt),
    project: selectedProject ?? null,
    profile: activeProfile?.slug ?? '',
    theme: activeThemeId(),
    tiles: workbench.current ? Array.from(workbench.current.visible) : [],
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

  const updateDraft = useCallback((session: SessionKey, draft: Draft) => {
    didSelectInitial.current = true;
    drafts.setDraft(session, draft);
  }, [drafts]);

  const draftLaunch = useDraftLaunch({
    newProject, projectsRevision, historyLoading: history.status === 'loading', drafts, operations, navigation,
    didSelectInitial, select, setCreated, focusEditor, invalidateHistory, sessionLaunchChoices, clearSessionLaunchChoices,
    projectRepaired(project, folder, stillHere) {
      setProjectsRevision(value => value + 1);
      void loadProjects();
      if (stillHere && project) setDraftWorkspace({project, folder: {folder, available: true}});
    },
  });
  const {harness} = draftLaunch;

  const pinSession = useCallback(async (session: string, pinned: boolean) => { await changePin('session', session, pinned); }, [changePin]);
  const pinProject = useCallback(async (project: string, pinned: boolean) => { await changePin('project', project, pinned); }, [changePin]);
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
    operations.clear(session);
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
  }, [operations, drafts, select, sessionChanges]);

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
  const answer = useCallback(async (decision: string, values: string[], reason: string) => {
    if (!id) return;
    await client().answer(id, decision, values, reason);
    invalidate(id);
    invalidateHistory();
  }, [id, invalidate, invalidateHistory]);

  function createActionHost(): Omit<RendererActionHost, 'notify' | 'runShell'> {
    const target = createActionSession(id);
    return {
      openTile: tile => workbench.current?.openTile(tile),
      closeTile: tile => workbench.current?.closeTile(tile),
      focusTile: tile => { workbench.current?.focusTile(tile); },
      closeActiveTile: () => workbench.current?.closeActiveTile(),
      maximizeActivePane: () => workbench.current?.maximizeActivePane(),
      resetLayout: () => workbench.current?.resetLayout(),
      runLayoutCommand: command => workbench.current?.runLayoutCommand(command),
      navigate: command => target.move(runWorkspaceCommand(command, command === 'session.new' ? null : target.resolve())),
      interruptSession: async () => {
        const session = target.resolve();
        if (!session) return 'No active session to interrupt.';
        return control(session, 'interrupt');
      },
      focusComposer: focusEditor,
      focusSidebarSearch: () => runWorkspaceCommand('sidebar.search'),
      toggleSessionPin: async () => {
        const session = target.resolve();
        if (!session) return 'No active session to pin.';
        const pinned = (await client().listSessionPins()).includes(session);
        return changePin('session', session, !pinned);
      },
      showKeymap: () => runWorkspaceCommand('keymap.show'),
      openPage,
      insertDraft: text => {
        if (!text) return;
        const session = target.resolve();
        const {draft} = drafts.getSnapshot(session);
        updateDraft(session, changeDraftText(draft, draft.text + text));
        focusEditor();
      },
      sendPrompt: async text => {
        const session = await target.promptTarget(draftLaunch.startForPrompt);
        return send(session, {...emptyDraft, text});
      },
      selectTheme: theme => editTheme({kind: 'select', id: theme}),
      setThemeOverride: (key, value) => editTheme({kind: 'override', key, value}),
      switchProfile: slug => editProfile(() => switchProfile(slug)),
      copyText: text => navigator.clipboard.writeText(text),
    };
  }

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
  const mobileTools = useMemo(() => ({
    waiting: inbox.length,
    onInbox: () => setInboxOpen(true),
  }), [inbox.length]);

  const sessionContext = {
    id,
    project: id === null ? newProject : active?.project,
    harness: id ? active?.harness : harness,
    openProjects: () => setProjectsOpen(true),
  };
  const composerOptions = {
    ...sessionContext,
    openRules,
    onControlAccess: setControlAccess,
    waiting: active?.waiting ?? false,
    drafts, updateDraft, operations, operation,
    newSession: draftLaunch,
    busyMessageMode,
    mobile: mobileWeb,
    commandSearch: <Button label="Command palette" tooltip="Command palette" variant="ghost" size="sm" isIconOnly
      icon={<ComposerIcon name="search" />}
      onClick={event => workbench.current?.openCommandPalette(event.currentTarget.ownerDocument)} />,
    composerControls: <ProfileButtonBar label="Composer buttons" buttons={composerButtons} run={runButton} />,
  };
  const conversationOptions = {
    ...sessionContext,
    title: active ? sessionTitle(active) : id ? 'Session' : 'New session',
    activityChatJump,
    openChildSession: select,
    focusRequest,
    editor: composerEditor,
    workspace: draftWorkspace && draftWorkspace.project === newProject ? draftWorkspace.folder ?? null : undefined,
    answer,
    topbarControls: <ProfileButtonBar label="Topbar buttons" buttons={topbarButtons} run={runButton} />,
    mobileActions: mobileWeb ? {openPage, openRules, manageTiles: () => showTileAuthor(),
      openCommands: () => workbench.current?.openCommandPalette(document)} : undefined,
    compactNav: mobileWeb ? phone && (
      <Button label="Sessions" aria-haspopup="dialog" aria-expanded={picker} isIconOnly variant="ghost"
        className={inbox.length ? 'mobile-sessions-pending' : undefined}
        aria-description={inbox.length ? `Inbox: ${inbox.length} waiting` : undefined}
        icon={<Icon icon="menu" />} onClick={showPicker} />
    ) : compact && (
      <HStack className="compact-navigation" gap={1} vAlign="center">
        <Button label="Sessions" size="sm" variant="ghost" icon={<Icon icon="viewColumns" size="sm" />} onClick={showPicker} />
        <Button label="Manage tiles" tooltip="Manage tiles" size="sm" variant="ghost" isIconOnly
          icon={manageTilesIcon} onClick={() => showTileAuthor()} />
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
  const conversation = (tile: 'chat' | 'composer' | 'decisions') =>
    ({visible, detached}: TileView) => <ConversationTile tile={tile} visible={visible} detached={detached} />;
  const projectTool = (tile: keyof typeof projectPanels) =>
    ({detached}: TileView) => <ProjectTool tile={tile} active={active} detached={detached} projectsRevision={projectsRevision} />;
  const jam = (tile: 'jam' | 'jam.board' | 'jam.graph') => () => <JamPanel tile={tile} sessionId={id} />;
  const tiles: TileRenderers = {
    sidebar: () => <Sidebar {...sidebarProps} />,
    chat: conversation('chat'),
    composer: conversation('composer'),
    decisions: conversation('decisions'),
    notes: () => <NotesPanel project={active?.project ?? null} closeRequest={notesCloseRequest} />,
    files: projectTool('files'),
    terminal: view => view.shown && projectTool('terminal')(view),
    diff: projectTool('diff'),
    'process-manager': ({shown, detached}) => <ProcessManagerTile isVisible={shown} isDetached={detached} />,
    surfaces: ({shown, detached}) => <SurfacesTile sessionId={id} isVisible={shown} isDetached={detached}
      request={request?.overlay ? undefined : request} onActive={setVisibleSurface} />,
    usage: () => <section className="standalone-usage" aria-label="Usage"><UsagePanel session={id} revision={operation?.revision} /></section>,
    'screen.updates': () => <section className="standalone-updates" aria-label="Updates"><UpdatesPanel /></section>,
    appearance: () => <section className="standalone-appearance" aria-label="Appearance"><AppearanceSettings /></section>,
    'screen.models': ({detached}) => <ModelsScreen session={id} isDetached={detached} project={newProject}
      harness={id ? active?.harness ?? null : harness}
      onOpenAccounts={() => changePage({name: 'Settings', accounts: true})} />,
    'screen.agents': () => <AgentDefinitionsScreen session={id} />,
    'screen.workflows': () => <WorkflowsScreen session={id} project={newProject} harness={id ? active?.harness ?? null : harness} />,
    'screen.sessions': () => (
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
    ),
    'screen.projects': () => <ProjectsScreen {...projectsProps} />,
    jam: jam('jam'),
    'jam.board': jam('jam.board'),
    'jam.graph': jam('jam.graph'),
    agents: ({shown}) => <LiveAgentsPanel sessionId={id} shown={shown} onSelectSession={select} />,
    jobs: ({shown}) => <BackgroundJobsPanel sessionId={id} shown={shown} />,
    'session-activity': ({shown}) => (
      <SessionActivityPanel sessionId={id} shown={shown} sessions={activitySessions}
        onOpenTimeline={activateSession} onJumpToChat={jumpToActivitySource}
        onOpenDecisions={() => workbench.current?.openTile('decisions')} />
    ),
    session: ({shown}) => (
      <SessionTreePanel
        sessionId={id}
        shown={shown}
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
    ),
    btw: ({shown}) => <SideQuestionsPanel sessionId={id} shown={shown} />,
    harnesses: ({shown}) => <HarnessesPanel shown={shown} />,
    profiles: () => (
      <ProfilesPanel
        switchProfile={switchProfile}
        applyLayout={applyProfileLayout}
        currentLayout={currentProfileLayout}
        openTile={target => workbench.current?.openTile(target)}
        openTemplates={name => { window.focus(); setTemplateName(name); }}
        toggleLayoutLock={() => workbench.current?.runLayoutCommand('layout.lock.toggle')}
      />
    ),
    buttons: () => <ButtonsPanel run={runButton} />,
    peers: () => <PeersTile screen={false} onSessionForked={sessionForked} />,
    'screen.peers': () => <PeersTile screen onSessionForked={sessionForked} />,
    'remote-shell': () => <RemoteShellPanel />,
    tools: ({detached}) => <section className="standalone-tools" aria-label="Tools"><ToolsPanel detached={detached} /></section>,
    sandbox: ({detached}) => <section className="standalone-sandbox tools-panel" aria-label="Sandbox"><SandboxPanel detached={detached} /></section>,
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
        tiles={tiles}
        renderUserTile={(instance, definition) =>
          <UserTileBody instance={instance} definition={definition} session={id} revision={operation?.revision} />} />
  );
  return (
    <div className="workspace" data-mobile-nav={mobileWeb || undefined}>
      <SessionFeed value={sessionChanges}>
        {tabletSidebar && <Sidebar {...sidebarProps} mobile={mobileTools} />}
        <ChatSurfaces.Provider value={chatSurfaces}>
          <SelectedTranscript store={transcripts} id={id}>
            <ComposerContext value={composerOptions}>
              <ConversationTilesProvider options={conversationOptions}>{workbenchView}</ConversationTilesProvider>
            </ComposerContext>
          </SelectedTranscript>
        </ChatSurfaces.Provider>
        {request?.overlay && <Dialog aria-label="Surfaces" isOpen variant="fullscreen" padding={0}
          onOpenChange={open => { if (!open) setSurfaceRequest(undefined); }}>
          <VStack gap={0} height="100%" minHeight={0}>
            <HStack gap={2} align="center" padding={2}>
              <Button label="Back to chat" variant="ghost" onClick={() => setSurfaceRequest(undefined)} />
              <Text weight="semibold">Surfaces</Text>
            </HStack>
            <SurfacesTile sessionId={id} isVisible isDetached={false} request={request} />
          </VStack>
        </Dialog>}
        {compact && !tabletSidebar && <Dialog ref={sessionsPicker} aria-label="Sessions" isOpen={picker} onOpenChange={setPicker}
          variant={phone ? 'fullscreen' : 'standard'} width="min(90vw, 23rem)" maxHeight="min(75dvh, 38rem)" padding={0}>
          <Sidebar {...sidebarProps} mobile={phone ? mobileTools : undefined} onClose={closePicker} />
        </Dialog>}
      </SessionFeed>
      {mobileWeb && inboxOpen && <MobileInbox inbox={inbox} onClose={() => setInboxOpen(false)}
        onSelect={session => { setInboxOpen(false); select(session); }} />}
      {page && (page.name === 'Settings' || page.name === 'Configs' ? (
        <Dialog ref={workspacePage} aria-label={page.name} className="preferences-dialog" isOpen variant={phone ? 'fullscreen' : 'standard'}
          width="min(92dvw, 64rem)" maxHeight="85dvh" padding={0}
          onOpenChange={open => { if (!open) changePage(null); }}>
          <DialogHeader title={page.name} hasDivider className="preferences-dialog-header"
            onOpenChange={open => { if (!open) changePage(null); }} />
          <PreferencesPanel key={page.accounts ? 'Accounts' : page.rules ? 'Rules' : page.name}
            page={page.name} initialConfig={page.rules ? 'Rules' : undefined}
            chatRules={page.rules}
            initialSettings={page.accounts ? 'Accounts' : undefined} leaveRef={settingsLeave} />
        </Dialog>
      ) : (
        <Dialog ref={workspacePage} aria-label={page.name} isOpen variant={phone ? 'fullscreen' : 'standard'} width="min(90vw, 48rem)" maxHeight="85dvh"
          onOpenChange={open => { if (!open) setPage(null); }}>
          <div className="page-dialog-body">
            {page.name === 'Usage' ? <UsagePanel selection={page.selection} session={id} revision={operation?.revision} /> : <UpdatesPanel />}
          </div>
          <Button label="Close" size="sm" variant="secondary" onClick={() => setPage(null)} />
        </Dialog>
      ))}
      {templateName !== undefined && <LayoutTemplates initialName={templateName} switchProfile={switchProfile}
        onClose={() => setTemplateName(undefined)} />}
      {projectsOpen && <Dialog aria-label="Projects" isOpen variant={phone ? 'fullscreen' : 'standard'} width="min(92dvw, 56rem)" maxHeight="85dvh" padding={0}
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
