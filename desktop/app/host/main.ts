import {MAIN_WINDOW_TILE_KEY} from '../shared/window';
import type {BusySendMode} from '../../features/preferences/shared/api';
import {parseUserTileReview, parseUserTiles} from '../../features/user-tiles/shared/wiring';
import {registerFiles, type ProjectFilesNative} from '../../features/files/host/wiring';
import {registerDiff, type DiffProjectFs} from '../../features/diff/host/wiring';
import {registerTerminal, registerBrowserTerminals} from '../../features/terminal/host/wiring';
import {workspaceBranch, projectRoot, registerProjects, type ProjectsNative} from '../../features/projects/host/wiring';
import {createDetachedGestureGate} from '../../features/tiling/host/wiring';
import {applyAppIdentity, handoffArguments, stableLauncher, windowAppDetails} from './appIdentity';
import { app, BrowserWindow, clipboard, dialog, ipcMain, Menu, Notification, screen, session, shell, Tray, utilityProcess, type IpcMainInvokeEvent } from "electron";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { constants, existsSync } from "node:fs";
import { mkdir, open, rename, rm } from "node:fs/promises";
import { createRequire } from "node:module";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import {allowRendererRequest, createRendererContentRegistry} from './rendererRequests';
import type {Tile} from '../../features/tiling/shared/api';
import {DETACHED_DOCUMENT_URL, isDetachedDocumentResourceType, type LayoutState} from '../../features/tiling/shared/wiring';
import type {DeliveryOutcome, HarnessChoice, SendOutcome} from '../shared/api';
import type {MermaidPreview} from '../../features/mermaid/shared/wiring';
import type {ClientHandle, DesktopHandle} from './api';
import {
  assertRendererSender, MAX_LAYOUT_BYTES, parseStoredLayout,
  bridgeRequests, HARNESSES_CHANGED_CHANNEL, RENDERER_URL_ARG, requests,
  NOTES_CLOSE_CHANNEL, SESSION_CHANGES_CHANNEL, SOURCE_RENDERER_ARG, SOURCE_RENDERER_CHANNEL, tileWindowPolicy,
} from '../composition/ipc';
import {parseHarnesses, parseSessionRows} from '../../features/sessions/shared/wiring';
import {parseTranscript} from '../../features/transcript/shared/api';
import type {AsyncApi} from '../shared/ipc';
import type {Request} from '../shared/request';
import { resolveDataDir } from "./data-dir";
import {buildStartupDiagnostic, writeStartupDiagnostic, type StartupStage} from './startup-diagnostic';
import {bridgeExecutable, quitOnLastWindowClosed, startupBuild, titleBarOptions, usesFilesHelper, windowIconPath} from './platform';
import {registerAccounts, type AccountsNative} from '../../features/accounts/host/wiring';
import {registerSessionControls, type SessionControlsNative} from '../../features/session-controls/host/wiring';
import {registerSessionActivity, type SessionActivityNative} from '../../features/session-activity/host/wiring';
import {
  startSessionChanges, type SessionStartNative, type SessionChangesNative, registerSessions, type SessionsNative, startSessionInWorkspace,
} from '../../features/sessions/host/wiring';
import {decisionNotices, systemNotifier, type DecisionNoticesNative} from './notifications';
import type {VoiceNative} from '../../features/voice/host/api';
import {registerVoice} from '../../features/voice/host/wiring';
import {registerUpdates, type UpdatesNative} from '../../features/updates/host/wiring';
import {registerUsage, type UsageNative} from '../../features/usage/host/wiring';
import {registerPreferences, type PreferencesNative} from '../../features/preferences/host/wiring';
import {registerProfiles, type ProfilesNative} from '../../features/profiles/host/wiring';
import {registerProcessManager, type ProcessManagerNative} from '../../features/process-manager/host/wiring';
import {parseProjectName} from '../shared/projectName';
import {parseProjectNote} from '../../features/notes/shared/wiring';
import {createNotesCloseGate} from '../../features/notes/host/wiring';
import type {LocalImageStatus} from '../../features/images/shared/api';
import {localImagePath, type InspectedImage} from '../../features/images/shared/wiring';
import {registerJam, type JamNative} from '../../features/jam/host/wiring';
import {registerSurfaces, type SurfacesNative} from '../../features/surfaces/host/wiring';
import {SURFACE_DOCUMENT_EXTENSIONS, SURFACE_HTML_EXTENSIONS} from '../../features/surfaces/shared/wiring';
import {registerTheme, type ThemeNative} from '../../features/theme/host/wiring';
import {PEERS_NATIVE_EXPORTS, registerPeers, type PeersNative} from '../../features/peers/host/wiring';
import {REMOTE_SHELL_NATIVE_EXPORTS, registerRemoteShell, type RemoteShellNative} from '../../features/remote-shell/host/wiring';
import {registerDomainScreens, type DomainScreensNative} from '../../features/domain-screens/host/wiring';
import {registerTools, TOOLS_NATIVE_EXPORTS, type ToolsNative} from '../../features/tools/host/wiring';
import {webActions, WebServer, type WebNative, WebServing} from '../../features/web/host/wiring';
import {
  createWindowPlacement, DETACHED_WINDOW_MIN_SIZE, MAIN_WINDOW_MIN_SIZE,
  stableProfileSlug, type WindowPlacementController,
} from './window-placement';
import {parseStoredTileKey, tilePlacementKey} from '../composition/tilePlacement';

interface NativeBinding extends WebNative, AccountsNative, DecisionNoticesNative, SessionActivityNative, SessionChangesNative, SessionControlsNative, SessionStartNative, VoiceNative, UpdatesNative, UsageNative, PreferencesNative, ProfilesNative, ProcessManagerNative, ProjectFilesNative, DiffProjectFs, JamNative, ProjectsNative, SessionsNative, SurfacesNative, ThemeNative, PeersNative, RemoteShellNative, DomainScreensNative, ToolsNative {
  listSessions(dataDir: string): Promise<string>;
  listSessionPins(dataDir: string): Promise<string[]>;
  setSessionPinned(dataDir: string, id: string, pinned: boolean): Promise<void>;
  listProjectPins(dataDir: string): Promise<string[]>;
  setProjectPinned(dataDir: string, project: string, pinned: boolean): Promise<void>;
  renameProject(dataDir: string, from: string, to: string): Promise<void>;
  deleteProject(dataDir: string, project: string): Promise<void>;
  renameSession(dataDir: string, id: string, title: string): Promise<void>;
  moveSession(dataDir: string, id: string, project?: string): Promise<void>;
  deleteSession(dataDir: string, id: string): Promise<void>;
  transcript(dataDir: string, id: string): Promise<string>;
  renderMermaidPreview(source: string): Promise<MermaidPreview>;
  readFullOutput(dataDir: string, id: string, callId: string): Promise<string | null | undefined>;
  sentImage(dataDir: string, id: string, key: string): Promise<Buffer | null | undefined>;
  harnesses(dataDir: string, target?: 'omp2'): Promise<string>;
  reconnectSession(dataDir: string, id: string): Promise<void>;
  listNoteProjects(dataDir: string): Promise<string>;
  registerNoteFolder(dataDir: string, cwd: string): Promise<string>;
  loadProjectNote(dataDir: string, project: string): Promise<string>;
  saveProjectNote(dataDir: string, project: string, revision: string, text: string, shared: boolean): Promise<string>;
  send(request: {dataDir: string; id: string; text: string; images?: Buffer[]; mode?: BusySendMode; files?: {name: string; bytes: Buffer}[]; turn?: string}):
    Promise<Exclude<SendOutcome, {state: 'queued'}> | {state: 'queued'; rowId: string; delivery: Promise<DeliveryOutcome>}>;
  withdrawQueuedMessage(dataDir: string, id: string, rowId: string): Promise<void>;
  interrupt(dataDir: string, id: string): Promise<void>;
  answer(dataDir: string, id: string, decision: string, values: string[], reason: string): Promise<void>;
  userTiles(dataDir: string, revision: string | null): Promise<string | null | undefined>;
  saveUserTile(dataDir: string, definitionJson: string): Promise<void>;
  grantUserTile(dataDir: string, id: string, allow: boolean, reviewedJson?: string): Promise<string | undefined>;
  userTileState(dataDir: string, instance: string, revision: string, session: string | null): Promise<string>;
  persistUserTile(dataDir: string, instance: string, revision: string, value: string): Promise<void>;
  probeSessionImage(dataDir: string, id: string, path: string): Promise<LocalImageStatus>;
  readSessionImage(dataDir: string, id: string, path: string): Promise<InspectedImage | null | undefined>;
  updatesAppHandoff(dataDir: string): Promise<string | null | undefined>;
  migrateLegacyData(dataDir: string): Promise<void>;
  initWorkload(): string | null;
  shutdownWorkload(): void;
  shutdown?(dataDir: string): Promise<void>;
}

async function loadLayout(path: string): Promise<LayoutState | null> {
  try {
    const file = await open(path, constants.O_RDONLY | constants.O_NONBLOCK | constants.O_NOFOLLOW);
    try {
      const stat = await file.stat();
      if (!stat.isFile() || stat.size === 0 || stat.size > MAX_LAYOUT_BYTES) return null;
      const bytes = Buffer.allocUnsafe(stat.size + 1);
      let length = 0;
      while (length < bytes.length) {
        const { bytesRead } = await file.read(bytes, length, bytes.length - length);
        if (!bytesRead) break;
        length += bytesRead;
      }
      return length === bytes.length ? null : parseStoredLayout(bytes.subarray(0, length));
    } finally {
      await file.close();
    }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") {
      console.warn("Unable to read the Electron layout:", error);
    }
    return null;
  }
}

async function saveLayout(dataDir: string, path: string, layout: LayoutState): Promise<void> {
  await mkdir(dataDir, { recursive: true, mode: 0o700 });
  const temp = `${path}.${randomUUID()}.tmp`;
  const file = await open(temp, "wx", 0o600);
  try {
    try {
      await file.writeFile(JSON.stringify(layout));
      await file.sync();
    } finally {
      await file.close();
    }
    await rename(temp, path);
  } catch (error) {
    await rm(temp, { force: true });
    throw error;
  }
}

const STARTUP_DIAGNOSTIC_TIMEOUT_MS = 1500;
let startupStage: StartupStage = 'app-ready';
let startupDataDir: string | undefined;
let startupFailureHandled = false;

function failStartup(): void {
  if (startupFailureHandled) return;
  startupFailureHandled = true;
  let finished = false;
  let timer: NodeJS.Timeout | undefined;
  const finish = () => {
    if (finished) return;
    finished = true;
    clearTimeout(timer);
    app.exit(1);
  };
  timer = setTimeout(finish, STARTUP_DIAGNOSTIC_TIMEOUT_MS);
  let version = 'unknown';
  try { version = app.getVersion(); } catch {}
  const build = startupBuild(version, app.isPackaged === true);
  try {
    const record = buildStartupDiagnostic(startupStage, build);
    console.error(`Unable to start Oh My GUI Desktop: ${record.build.name} ${record.build.version} (${record.build.packaged ? 'packaged' : 'source'}, ${record.build.platform}/${record.build.arch}) failed at ${record.stage}`);
  } catch {}
  let dataDir = startupDataDir;
  if (!dataDir) {
    try { dataDir = resolveDataDir(); } catch {
      try { dataDir = app.getPath('userData'); } catch {}
    }
  }
  let write: Promise<void>;
  try {
    write = dataDir ? writeStartupDiagnostic(dataDir, startupStage, build) : Promise.resolve();
  } catch {
    write = Promise.resolve();
  }
  void write.then(finish, finish);
}

async function start(): Promise<void> {
  if (!app.requestSingleInstanceLock()) {
    app.quit();
    return;
  }
  Menu.setApplicationMenu(null);
  const rendererDir = join(__dirname, "renderer");
  const entryURL = pathToFileURL(join(rendererDir, "index.html"));
  const windowIcon = windowIconPath(__dirname);
  if (entryURL.hostname) throw new Error("The desktop package must be on a local filesystem");
  const devEntry = join(__dirname, '..', 'build', 'dev.mjs');
  const source = !app.isPackaged && process.defaultApp && existsSync(devEntry);
  let server: Electron.UtilityProcess | undefined;
  let devHost: string | undefined;
  let expectedURL = entryURL.href;
  let switching = false;

  function selectRenderer(port?: number) {
    devHost = port ? `127.0.0.1:${port}` : undefined;
    expectedURL = devHost ? `http://${devHost}/app/renderer/dev.html` : entryURL.href;
  }

  function stopRefresh() {
    const child = server;
    server = undefined;
    selectRenderer();
    child?.kill();
  }

  async function startRefresh() {
    const child = utilityProcess.fork(devEntry, [], {serviceName: 'Fast Refresh'});
    server = child;
    const stopped = new AbortController();
    child.once('exit', () => {
      stopped.abort();
      if (server !== child) return;
      server = undefined;
      if (!devHost) return;
      selectRenderer();
      if (quitState === 'running' && mainWindow && !mainWindow.isDestroyed()) {
        void mainWindow.loadURL(expectedURL).catch(failStartup);
      }
    });
    const signal = AbortSignal.any([stopped.signal, AbortSignal.timeout(15_000)]);
    const [port] = await once(child, 'message', {signal}).catch(cause => {
      throw new Error('Fast Refresh could not start. Check your desktop dependencies.', {cause});
    });
    if (server !== child || !Number.isInteger(port) || port < 1 || port > 65535) {
      throw new Error('Invalid Fast Refresh server port.');
    }
    selectRenderer(port);
  }
  startupStage = 'data-directory';
  const dataDir = resolveDataDir();
  startupDataDir = dataDir;
  const layoutPath = join(dataDir, "electron-layout.json");
  const backgroundFlag = join(dataDir, "electron-keep-running");
  let background = existsSync(backgroundFlag);
  let tray: Tray | undefined;
  let trayHintShown = false;
  let saved = Promise.resolve();
  startupStage = 'native-bindings';
  const requireNative = createRequire(__filename);
  const bridgePath = join(__dirname, '..', 'native', bridgeExecutable);
  if (!process.env.OMGUI_LSP_BRIDGE && existsSync(bridgePath)) process.env.OMGUI_LSP_BRIDGE = bridgePath;
  const filesHelperPath = join(__dirname, '..', 'native', 'omgui-files');
  if (usesFilesHelper && !process.env.OMGUI_FILES_HELPER && existsSync(filesHelperPath)) {
    process.env.OMGUI_FILES_HELPER = filesHelperPath;
  }
  const native = requireNative(join(__dirname, "..", "native", "omgui_app.node")) as NativeBinding;
  for (const method of [
    "listSessions", "watchSessionChanges", "listSessionPins", "setSessionPinned", "transcript", "readFullOutput", "harnesses", "startSession", "send",
    "sessionTimeline",
    "renderMermaidPreview",
    "reconnectSession",
    "listProjectPins", "setProjectPinned", "renameSession", "moveSession", "deleteSession", "projectSessionFolder",
    "renameProject", "deleteProject", "repairProjectFolder",
    "sessionExportExtension", "exportSession", "importSession",
    "listProjects", "projectOverview", "createProject", "setProjectFolder", "saveProjectSettings", "setProjectSessionIncluded",
    "profilesSnapshot", "profilesSwitch", "profilesCreate", "profilesRename", "profilesDelete", "profilesSaveLayout",
    "profilesExport", "profilesImport", "profilesActiveFolder", "profilesSaveButton", "profilesDeleteButton", "profilesSaveBar",
    "profilesPrepareButton", "profilesRunButtonShell", "profilesFinishButton",
    "interrupt", "answer",
    "pendingDecisionNotices",
    "probeSessionImage", "readSessionImage", "updatesAppHandoff", "migrateLegacyData", "initWorkload", "shutdownWorkload",
    "surfacesSnapshot", "surfacesOpenUrl", "surfacesOpenFile", "surfacesConnect", "surfacesOpenAvailable", "surfacesClose",
    "surfacesSetCapture", "surfacesFrame", "surfacesRelease", "surfacesInput", "surfacesDocument", "surfacesPage",
    "surfacesLinkUrl", "surfacesOpenSessionFile", "surfacesPreview",
    ...PEERS_NATIVE_EXPORTS, ...REMOTE_SHELL_NATIVE_EXPORTS,
    ...TOOLS_NATIVE_EXPORTS,
  ] as const) {
    if (typeof native[method] !== "function") throw new Error(`Native binding does not export ${method}`);
  }
  await native.migrateLegacyData(dataDir);
  function relaunch(executable: string) {
    app.relaunch({execPath: executable, args: handoffArguments(process.argv.slice(1), launcher)});
    app.quit();
  }
  startupStage = 'update-handoff';
  if (app.isPackaged) {
    const installed = await native.updatesAppHandoff(dataDir).catch(error => {
      console.error("Unable to start the installed desktop update; using this build:", error);
      return null;
    });
    if (installed) {
      relaunch(installed);
      return;
    }
  }
  startupStage = 'host-setup';
  const workloadWarning = native.initWorkload();
  if (workloadWarning) console.warn(workloadWarning);

  let quitState: "running" | "stopping" | "stopped" = "running";
  let restartExecutable: string | undefined;
  let mainWindow: BrowserWindow | undefined;
  let placement: WindowPlacementController | undefined;
  const notesClose = createNotesCloseGate();
  function sendNotesClose(window: BrowserWindow, id: number): void {
    window.webContents.send(NOTES_CLOSE_CHANNEL, id);
  }
  let restoreApproval: ((approved: boolean) => void) | undefined;
  function finishRestoreReview(approved: boolean) {
    const resolve = restoreApproval;
    restoreApproval = undefined;
    resolve?.(approved);
  }
  function resetNotesClose(): void {
    if (notesClose.setReady(false)) restartExecutable = undefined;
    finishRestoreReview(false);
  }
  let closingApproved = false;
  function hostWindow() {
    if (quitState !== 'running' || !mainWindow || mainWindow.isDestroyed()) throw new Error('Open the desktop workspace first.');
    return mainWindow;
  }
  const resolveRoot = projectRoot(native, dataDir);
  const actions = webActions(native, dataDir, hostWindow, {requests, bridgeRequests});
  const releaseTerminal = registerBrowserTerminals(actions.register, resolveRoot, async (folder, signal) => {
    const answer = await dialog.showMessageBox(hostWindow(), {
      type: 'warning', message: 'Allow a paired browser to start a local shell?',
      detail: `${folder}\n\nCommands run with your permissions, outside the chat harness.`,
      buttons: ['Cancel', 'Start shell'], defaultId: 0, cancelId: 0, noLink: true,
      signal: AbortSignal.any([signal, AbortSignal.timeout(45_000)]),
    });
    return answer.response === 1;
  });
  actions.register(requests.copyFullOutput, async (_, session, call) => (await native.readFullOutput(dataDir, session, call)) ?? null);
  actions.register(requests.themeRead, async (_, ...args) => JSON.parse(await native.themeRead(dataDir, ...args)));
  function webChanged() {
    if (mainWindow && !mainWindow.isDestroyed()) mainWindow.webContents.send('web:changed');
  }
  const web = new WebServer(native, dataDir, join(__dirname, 'web'), {
    invoke: actions.invoke,
    release(client) {
      releaseTerminal(client);
      releaseShells(client);
      releasePeers(client);
      actions.release(client);
    },
    changed: webChanged,
    async confirm(label, code, signal) {
      const window = hostWindow();
      window.show();
      const {response} = await dialog.showMessageBox(window, {
        type: 'warning', title: 'Pair a browser', message: `Allow ${label} to control this workspace?`,
        detail: `Pairing code: ${code}\n\nOnly approve if this code matches your browser. This grants access to projects, files, live sessions and agent actions for 30 days. Revoke in Settings → Web app.`,
        buttons: ['Deny', 'Approve'], defaultId: 0, cancelId: 0, noLink: true, signal,
      });
      return response === 1 && !signal.aborted && window === mainWindow && quitState === 'running';
    },
  });
  const serving = new WebServing(web, dataDir, webChanged);
  let notificationFailed = false;
  function reportNotificationFailure(error: unknown) {
    if (notificationFailed) return;
    notificationFailed = true;
    console.warn("System notifications are unavailable:", error);
  }
  const notify = systemNotifier(({title, body}) => {
    try {
      if (!Notification.isSupported()) return;
      const notification = new Notification({title, body});
      notification.on("failed", (_event, error) => reportNotificationFailure(error));
      notification.on("click", reopen);
      notification.show();
    } catch (error) {
      reportNotificationFailure(error);
    }
  });
  const updateDecisionNotices = notify && decisionNotices(native, dataDir, () => {
    if (quitState !== "running" || !mainWindow || mainWindow.isDestroyed()) return false;
    return (background && !mainWindow.isVisible()) || !BrowserWindow.getFocusedWindow();
  }, notify, error => console.warn("Unable to read pending decision notifications:", error));
  const sessionChanges = startSessionChanges(native, dataDir, message => {
    web.publish(message);
    if (mainWindow && !mainWindow.isDestroyed() && quitState === "running") {
      const contents = mainWindow.webContents;
      if (!contents.isDestroyed() && contents.mainFrame?.url === expectedURL) {
        contents.send(SESSION_CHANGES_CHANNEL, message);
      }
    }
    if (quitState === "running") return updateDecisionNotices?.(message.changes);
  });
  const shutdown = native.shutdown;
  app.on("before-quit", (event) => {
    if (quitState === "stopped") return;
    event.preventDefault();
    if (quitState === "stopping") return;
    const window = mainWindow;
    if (window && !window.isDestroyed() && !closingApproved &&
        notesClose.request('quit', id => sendNotesClose(window, id))) return;
    beginQuit();
  });

  function beginQuit(): void {
    quitState = "stopping";
    placement?.captureOpenWindows();
    tray?.destroy();
    stopRefresh();
    sessionChanges.stop();
    void (async () => {
      try {
        await serving.shutdown().catch(error => console.warn('Unable to stop web access:', error));
        await saved;
        await placement?.flush();
        await shutdown?.(dataDir);
      } catch (error) {
        console.error("Unable to shut down Oh My GUI Desktop:", error);
        app.exit(1);
        return;
      } finally {
        native.shutdownWorkload();
      }
      quitState = "stopped";
      if (restartExecutable) relaunch(restartExecutable);
      else app.quit();
    })();
  }

  const rendererContents = createRendererContentRegistry();
  const rendererSession = session.fromPartition("omgui-desktop", { cache: false });
  app.on('web-contents-created', (_event, contents) => {
    contents.on("will-frame-navigate", event => {
      const reloadURL = rendererContents.role(contents.id) === 'main' && devHost ? expectedURL : undefined;
      if (!event.isMainFrame || event.url !== reloadURL) event.preventDefault();
    });
    contents.on("will-redirect", event => event.preventDefault());
    contents.on("will-attach-webview", event => event.preventDefault());
    contents.setWindowOpenHandler(() => ({ action: "deny" }));
    const id = contents.id;
    contents.once("destroyed", () => rendererContents.release(id));
    setImmediate(() => {
      if (rendererContents.role(id) || contents.isDestroyed() || contents.session !== rendererSession) return;
      const owner = BrowserWindow.fromWebContents(contents);
      if (owner) owner.destroy();
      else contents.close({waitForBeforeUnload: false});
    });
  });
  rendererSession.setSpellCheckerEnabled(false);
  rendererSession.setPermissionCheckHandler(() => false);
  rendererSession.setDevicePermissionHandler(() => false);
  rendererSession.on("will-download", (event) => event.preventDefault());
  const detachedDocumentPolicy = {url: DETACHED_DOCUMENT_URL, allowsResource: isDetachedDocumentResourceType};
  rendererSession.webRequest.onHeadersReceived((details, callback) => {
    if (details.url !== new URL('tile-host.worker.js', expectedURL).href) return callback({});
    callback({responseHeaders: {...details.responseHeaders,
      'Content-Security-Policy': ["default-src 'none'; script-src 'unsafe-eval'"]}});
  });
  rendererSession.webRequest.onBeforeRequest((request, callback) => {
    callback({cancel: !allowRendererRequest(request, rendererContents.role(request.webContentsId), expectedURL, rendererDir, detachedDocumentPolicy, devHost)});
  });

  function requireMainWindow(event: Pick<IpcMainInvokeEvent, "sender" | "senderFrame">): BrowserWindow {
    const window = mainWindow;
    if (!window || window.isDestroyed()) throw new Error("Unauthorized desktop IPC sender");
    const contents = window.webContents;
    const frame = event.senderFrame;
    assertRendererSender(!contents.isDestroyed() && event.sender === contents && frame === contents.mainFrame,
      frame?.url, expectedURL);
    if (quitState !== "running") throw new Error("Oh My GUI Desktop is shutting down");
    return window;
  }
  ipcMain.handle('web:state', event => {
    requireMainWindow(event);
    return serving.state();
  });
  ipcMain.handle('web:enable', (event, enabled: unknown) => {
    requireMainWindow(event);
    if (typeof enabled !== 'boolean') throw new TypeError('Invalid web app setting.');
    return serving.setEnabled(enabled);
  });
  ipcMain.handle('web:revoke', async (event, id: unknown) => {
    requireMainWindow(event);
    if (typeof id !== 'string') throw new TypeError('Invalid device.');
    await web.revoke(id);
    return serving.state();
  });
  ipcMain.handle('web:copy', event => {
    requireMainWindow(event);
    const {url} = web.state();
    if (!url) throw new Error('Web access is disabled.');
    clipboard.writeText(url);
  });
  const resetsNetwork = new Set<Request<unknown[]>>([
    requests.peersSetTailscaleMode, requests.peersRestartNode, requests.peersTailscaleLogout,
    requests.peersSaveTailscaleSettings, requests.peersSubmitTailscaleAuthKey,
  ]);
  const changesWorkspace = new Set<Request<unknown[]>>([
    requests.themeEdit, requests.profilesSwitch, requests.saveUserTile, requests.grantUserTile,
    requests.createProject, requests.setProjectFolder, requests.renameProject, requests.deleteProject,
    requests.setSessionPinned, requests.setProjectPinned,
  ]);

  const changesHarnesses = new Set<Request<unknown[]>>([
    requests.harnessesSetDefault, requests.harnessesChooseExecutable, requests.harnessesResetExecutable,
  ]);
  const handle: DesktopHandle = <Args extends unknown[]>(
    request: Request<Args>, run: (window: BrowserWindow, ...args: Args) => Promise<unknown>,
  ) => {
    const workspaceRun = changesWorkspace.has(request) ? async (window: BrowserWindow, ...args: Args) => {
      const result = await run(window, ...args);
      web.notify('workspace');
      return result;
    } : changesHarnesses.has(request) || request.channel === requests.preferencesEditSetting.channel ? async (window: BrowserWindow, ...args: Args) => {
      const result = await run(window, ...args);
      if (request.channel !== requests.preferencesEditSetting.channel || (args[0] as {kind: string}).kind === 'defaultHarness') {
        web.notify('harnesses');
        if (mainWindow && !mainWindow.isDestroyed()) mainWindow.webContents.send(HARNESSES_CHANGED_CHANNEL);
      }
      return result;
    } : run;
    const execute = request.channel === requests.profilesSwitch.channel ? async (window: BrowserWindow, ...args: Args) => {
      placement?.prepareProfileSwitch();
      const result = await workspaceRun(window, ...args);
      const active = (result as {activeSlug?: unknown} | null | undefined)?.activeSlug;
      placement?.completeProfileSwitch(active, MAIN_WINDOW_MIN_SIZE);
      return result;
    } : request.channel === requests.profilesSnapshot.channel ? async (window: BrowserWindow, ...args: Args) => {
      const result = await workspaceRun(window, ...args);
      const active = (result as {activeSlug?: unknown} | null | undefined)?.activeSlug;
      placement?.syncProfileSlug(active, MAIN_WINDOW_MIN_SIZE);
      return result;
    } : request.channel === requests.profilesDelete.channel ? async (window: BrowserWindow, ...args: Args) => {
      const result = await workspaceRun(window, ...args);
      placement?.deleteProfile(args[0]);
      return result;
    } : workspaceRun;
    actions.share(request, execute);
    ipcMain.handle(request.channel, async (event, ...args: unknown[]) => {
      const window = requireMainWindow(event);
      const parsed = request.parse(args);
      if (resetsNetwork.has(request)) return serving.pauseFor(async () => execute(requireMainWindow(event), ...parsed));
      return execute(window, ...parsed);
    });
  };
  if (source) {
    handle(bridgeRequests.toggleFastRefresh, async window => {
      if (switching) throw new Error('Fast Refresh is already switching.');
      switching = true;
      try {
        const action = devHost ? 'Disable' : 'Enable';
        const {response} = await dialog.showMessageBox(window, {
          type: 'question', message: `${action} Fast Refresh?`,
          detail: 'This reloads the window and discards unsaved drafts and notes. Running tasks continue.',
          buttons: ['Cancel', `${action} and reload`], defaultId: 0, cancelId: 0,
        });
        if (response !== 1 || window.isDestroyed() || quitState !== 'running') return;
        if (devHost) stopRefresh();
        else await startRefresh();
        if (!window.isDestroyed() && quitState === 'running') await window.loadURL(expectedURL);
      } catch (error) {
        stopRefresh();
        if (!window.isDestroyed() && quitState === 'running' && window.webContents.getURL() !== expectedURL) {
          await window.loadURL(expectedURL);
        }
        throw error;
      } finally {
        switching = false;
      }
    });
  }
  registerAccounts(handle, native, dataDir, {
    openExternal: url => shell.openExternal(url),
    writeClipboard: text => clipboard.writeText(text),
  });
  registerSessionControls(handle, native, dataDir);
  registerSessionActivity(handle, native, dataDir, chooseExecutable);
  const takeMicrophone = registerVoice(handle, native, dataDir);
  rendererSession.setPermissionRequestHandler((contents, permission, callback, details) => {
    callback(permission === 'media' && contents === mainWindow?.webContents &&
      details.isMainFrame && details.requestingUrl === expectedURL && 'mediaTypes' in details &&
      details.mediaTypes?.length === 1 && details.mediaTypes[0] === 'audio' && takeMicrophone(contents));
  });
  registerUpdates(handle, native, dataDir, {
    isPackaged: app.isPackaged,
    showMessageBox: (window, options) => dialog.showMessageBox(window, options),
    approveRestore: async window => {
      if (quitState !== "running" || restartExecutable) throw new Error("The desktop is already closing.");
      return new Promise<boolean>((resolve, reject) => {
        if (notesClose.request('restore', id => sendNotesClose(window, id))) restoreApproval = resolve;
        else reject(new Error("Finish closing the desktop or wait for it to load, then try the restore again."));
      });
    },
    restart(executable) {
      restartExecutable = executable;
      if (quitState === "running") app.quit();
    },
  });
  registerUsage(handle, native, dataDir);
  const preferencesProject = registerPreferences(handle, native, dataDir);
  registerDomainScreens(handle, native, dataDir, preferencesProject, (window, options) => dialog.showMessageBox(window, options));
  const profiles = registerProfiles(handle, native, dataDir, folder => shell.openPath(folder), {
    showSaveDialog: (window, options) => dialog.showSaveDialog(window, options),
    showOpenDialog: (window, options) => dialog.showOpenDialog(window, options),
    showMessageBox: (window, options) => dialog.showMessageBox(window, options),
  }, () => quitState !== "running");
  registerProcessManager(handle, native, dataDir, dialog, () => quitState !== 'running');
  registerTools(handle, native, dataDir, url => shell.openExternal(url));
  const bindWindowTheme = registerTheme(handle, native, dataDir, screen);
  registerJam(handle, native, dataDir);
  registerSessions(handle, native, dataDir, () => quitState !== "running");
  registerProjects(handle, native, dataDir, (window) => chooseFolder(window));
  registerFiles(handle, native, resolveRoot);
  registerDiff(handle, native, resolveRoot);
  const bindTerminal = registerTerminal(handle, resolveRoot);
  registerSurfaces(handle, native, dataDir, {
    chooseFile: window => chooseSurfaceFile(window),
    openExternal: url => shell.openExternal(url),
  });
  const clientHandle: ClientHandle = (request, run) => {
    actions.register(request, run);
    ipcMain.handle(request.channel, (event, ...args: unknown[]) => run(requireMainWindow(event), ...request.parse(args)));
  };
  const releasePeers = registerPeers(handle, clientHandle, native, dataDir, {
    chooseFolder: window => chooseFolder(window, "Choose a folder to share"),
    openExternal: url => shell.openExternal(url),
    writeClipboard: text => clipboard.writeText(text),
  });
  const releaseShells = registerRemoteShell(handle, clientHandle, native, dataDir);
  void native.peersSnapshot(dataDir).catch(error => console.warn("The peer endpoint didn't start:", error));
  serving.restore();
  let initialProfileSlug = 'default';
  try {
    const initialProfiles = JSON.parse(await native.profilesSnapshot(dataDir)) as {activeSlug?: unknown};
    initialProfileSlug = stableProfileSlug(initialProfiles?.activeSlug) ?? 'default';
  } catch (error) {
    console.warn("Unable to read the active profile for window placement:", error);
  }
  placement = createWindowPlacement({
    parseStoredTileKey,
    dataDir,
    screen,
    initialProfileSlug,
  });
  await placement.load();

  handle(requests.probeSessionImage, async (_window, id, destination) =>
    native.probeSessionImage(dataDir, id, localImagePath(destination)).catch(() => 'disallowed' as const));
  handle(requests.readSessionImage, async (_window, id, destination) =>
    (await native.readSessionImage(dataDir, id, localImagePath(destination)).catch(() => null)) ?? null);

  handle(requests.listNoteProjects, async () => {
    const projects: unknown = JSON.parse(await native.listNoteProjects(dataDir));
    if (!Array.isArray(projects)) throw new TypeError('Invalid native project list');
    return projects.map(parseProjectName);
  });
  handle(requests.loadProjectNote, async (_window, project) =>
    parseProjectNote(JSON.parse(await native.loadProjectNote(dataDir, project))));
  handle(requests.saveProjectNote, async (_window, project, revision, text, shared) =>
    parseProjectNote(JSON.parse(await native.saveProjectNote(dataDir, project, revision, text, shared))));
  handle(requests.answerNotesClose, async (window, id, answer) => {
    switch (notesClose.answer(id, answer)) {
      case 'prompt':
        if (window.isMinimized()) window.restore();
        window.show();
        window.focus();
        break;
      case 'cancel':
        finishRestoreReview(false);
        restartExecutable = undefined;
        break;
      case 'restore':
        finishRestoreReview(true);
        break;
      case 'quit':
        finishRestoreReview(false);
        beginQuit();
        break;
      case 'close':
        closingApproved = true;
        window.close();
        break;
    }
  });

  handle(requests.listSessions, async () => parseSessionRows(await native.listSessions(dataDir)));
  handle(bridgeRequests.sessionChangesSnapshot, async () => sessionChanges.snapshot());
  handle(requests.listSessionPins, () => native.listSessionPins(dataDir));
  handle(requests.setSessionPinned, (_window, id, pinned) => native.setSessionPinned(dataDir, id, pinned));
  handle(requests.listProjectPins, () => native.listProjectPins(dataDir));
  handle(requests.setProjectPinned, (_window, project, pinned) => native.setProjectPinned(dataDir, project, pinned));
  handle(requests.renameProject, (_window, from, to) => native.renameProject(dataDir, from, to));
  handle(requests.deleteProject, (_window, project) => native.deleteProject(dataDir, project));
  handle(requests.renameSession, (_window, id, title) => native.renameSession(dataDir, id, title));
  handle(requests.moveSession, (_window, id, project) => native.moveSession(dataDir, id, project ?? undefined));
  handle(requests.deleteSession, (_window, id) => native.deleteSession(dataDir, id));
  handle(requests.transcript, async (_window, id) => {
    const view = parseTranscript(await native.transcript(dataDir, id));
    if (view.cwd) view.branch = await workspaceBranch(view.cwd);
    return view;
  });
  handle(requests.renderMermaidPreview, (_window, source) => native.renderMermaidPreview(source));
  handle(requests.copyFullOutput, async (_window, id, callId) => {
    const text = await native.readFullOutput(dataDir, id, callId);
    if (text == null) return {status: 'unavailable'} as const;
    await clipboard.writeText(text);
    return {status: 'copied'} as const;
  });
  handle(requests.sentImage, async (_window, id, key) => (await native.sentImage(dataDir, id, key)) ?? null);
  const harnessProbes = new Map<'omp2' | undefined, Promise<HarnessChoice[]>>();
  handle(requests.harnesses, (_window, target = undefined) => {
    let probe = harnessProbes.get(target);
    if (probe === undefined) {
      const started = (target === undefined ? native.harnesses(dataDir) : native.harnesses(dataDir, target))
        .then(parseHarnesses)
        .finally(() => { if (harnessProbes.get(target) === started) harnessProbes.delete(target); });
      harnessProbes.set(target, started);
      probe = started;
    }
    return probe;
  });
  handle(requests.reconnectSession, (_window, id) => native.reconnectSession(dataDir, id));
  function delivery<Name extends 'send' | 'awaitDelivery' | 'withdrawQueuedMessage', A extends unknown[]>(
    request: Request<A, Name>, run: (client: object, ...args: A) => ReturnType<AsyncApi[NoInfer<Name>]>,
  ) {
    handle(request, run);
    actions.register(request, run);
  }
  const deliveries = new WeakMap<object, Map<string, {
    session: string; rowId: string; outcome: Promise<DeliveryOutcome>; claimed: boolean;
  }>>();
  delivery(requests.send, async (window, id, text, images = undefined, mode = undefined, files = undefined, turn = undefined): Promise<SendOutcome> => {
    const result = await native.send({
      dataDir, id, text, mode, turn,
      images: images?.map(image => Buffer.from(image.buffer, image.byteOffset, image.byteLength)),
      files: files?.map(file => ({name: file.name, bytes: Buffer.from(file.bytes.buffer, file.bytes.byteOffset, file.bytes.byteLength)})),
    });
    if (result.state !== 'queued') return result;
    const receipt = randomUUID();
    let pending = deliveries.get(window);
    if (!pending) deliveries.set(window, pending = new Map());
    const outcome = result.delivery.catch((): DeliveryOutcome => ({
      state: 'unconfirmed', message: 'The delivery receipt was lost.',
    }));
    pending.set(receipt, {session: id, rowId: result.rowId, outcome, claimed: false});
    return {state: 'queued', receipt, rowId: result.rowId};
  });
  delivery(requests.awaitDelivery, async (window, id, receipt): Promise<DeliveryOutcome> => {
    const pending = deliveries.get(window);
    const delivery = pending?.get(receipt);
    if (!pending || delivery?.session !== id || delivery.claimed) {
      throw new Error('This delivery receipt is not available for the session.');
    }
    delivery.claimed = true;
    try {
      return await delivery.outcome;
    } finally {
      pending.delete(receipt);
    }
  });
  delivery(requests.withdrawQueuedMessage, async (window, id, receipt) => {
    const delivery = deliveries.get(window)?.get(receipt);
    if (delivery?.session !== id) throw new Error('Queued message can no longer be withdrawn');
    await native.withdrawQueuedMessage(dataDir, id, delivery.rowId);
    await delivery.outcome;
  });
  handle(requests.interrupt, (_window, id) => native.interrupt(dataDir, id));
  handle(requests.answer, (_window, id, decision, values, reason) => native.answer(dataDir, id, decision, values, reason));
  handle(requests.backgroundMode, async () => {
    await saved;
    return background;
  });
  handle(requests.setBackgroundMode, (_window, enabled) => {
    const write = saved.then(async () => {
      if (background === enabled) return;
      if (enabled) {
        await mkdir(dataDir, {recursive: true, mode: 0o700});
        await (await open(backgroundFlag, 'wx', 0o600)).close();
      } else {
        await rm(backgroundFlag, {force: true});
      }
      background = enabled;
      updateTray();
    });
    saved = write.catch(() => {});
    return write;
  });
  handle(requests.quitApp, async () => app.quit());
  handle(requests.loadLayout, async () => {
    await saved;
    return loadLayout(layoutPath);
  });
  handle(requests.saveLayout, (_window, layout) => {
    const write = saved.then(() => saveLayout(dataDir, layoutPath, layout));
    saved = write.catch(() => {});
    return write;
  });

  handle(requests.userTiles, async (_window, revision) => {
    const catalog = await native.userTiles(dataDir, revision);
    return catalog == null ? null : parseUserTiles(catalog);
  });
  handle(requests.saveUserTile, (_window, definition) => native.saveUserTile(dataDir, JSON.stringify(definition)));
  handle(requests.userTileState, async (_window, instance, revision, session) =>
    JSON.parse(await native.userTileState(dataDir, instance, revision, session)));
  handle(requests.persistUserTile, (_window, instance, revision, value) => native.persistUserTile(dataDir, instance, revision, value));

  let reviewingUserTile = false;
  handle(requests.grantUserTile, async (window, id, allow) => {
    if (!allow) { await native.grantUserTile(dataDir, id, false); return; }
    if (reviewingUserTile) throw new Error("A user tile permission is already being reviewed");
    reviewingUserTile = true;
    try {
      const frame = window.webContents.mainFrame;
      const reviewed = await native.grantUserTile(dataDir, id, true);
      if (!reviewed) throw new Error("Missing user tile review");
      const definition = parseUserTileReview(reviewed);
      if (definition.id !== id || !definition.sessionRead) {
        throw new Error("This user tile does not request session transcript access");
      }
      if (definition.granted || quitState !== "running" || window.isDestroyed()) return;
      requireMainWindow({ sender: window.webContents, senderFrame: frame });

      const title = definition.title.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu, " ");
      const { response } = await dialog.showMessageBox(window, {
        type: "warning",
        title: "Allow session transcript access?",
        message: `Allow “${title}” (${id}) to read the selected session’s transcript?`,
        detail: "This read-only permission applies to the current script. Changing the script requires a new grant.",
        buttons: ["Cancel", "Allow"],
        defaultId: 0,
        cancelId: 0,
        noLink: true,
      });
      if (response !== 1 || quitState !== "running" || window.isDestroyed()) return;
      requireMainWindow({ sender: window.webContents, senderFrame: frame });
      await native.grantUserTile(dataDir, id, true, reviewed);
    } finally {
      reviewingUserTile = false;
    }
  });

  let choosingFolder = false;
  async function chooseExecutable(window: BrowserWindow, harness: string): Promise<string | null> {
    const frame = window.webContents.mainFrame;
    const { canceled, filePaths: [executable] } = await dialog.showOpenDialog(window, {
      title: `Choose the ${harness} program`,
      properties: ["openFile"],
    });
    if (canceled || !executable || quitState !== "running" || window.isDestroyed()) return null;
    requireMainWindow({ sender: window.webContents, senderFrame: frame });
    return executable;
  }

  async function chooseSurfaceFile(window: BrowserWindow): Promise<string | null> {
    const frame = window.webContents.mainFrame;
    const { canceled, filePaths: [path] } = await dialog.showOpenDialog(window, {
      title: "Open a file as a surface",
      properties: ["openFile"],
      filters: [
        { name: "Documents and pages", extensions: [...SURFACE_DOCUMENT_EXTENSIONS, ...SURFACE_HTML_EXTENSIONS] },
      ],
    });
    if (canceled || !path || quitState !== "running" || window.isDestroyed()) return null;
    requireMainWindow({ sender: window.webContents, senderFrame: frame });
    return path;
  }

  async function chooseFolder(window: BrowserWindow, title = "Choose a project folder"): Promise<string | null> {
    if (choosingFolder) throw new Error("A folder is already being selected");
    choosingFolder = true;
    try {
      const frame = window.webContents.mainFrame;
      const { canceled, filePaths: [cwd] } = await dialog.showOpenDialog(window, {
        title,
        properties: ["openDirectory"],
      });
      if (canceled || !cwd || quitState !== "running" || window.isDestroyed()) return null;
      requireMainWindow({ sender: window.webContents, senderFrame: frame });
      return cwd;
    } finally {
      choosingFolder = false;
    }
  }

  handle(requests.chooseNoteProject, async (window) => {
    const cwd = await chooseFolder(window);
    return cwd === null ? null : parseProjectName(await native.registerNoteFolder(dataDir, cwd));
  });

  let startingSession = false;
  async function selectOnDesktop(): Promise<never> {
    throw new Error('Choose or repair the project folder on the desktop computer first.');
  }
  actions.register(requests.startSession, (_, ...args) => startSessionInWorkspace(native, dataDir, {
    authorized: () => quitState === 'running',
    choose: selectOnDesktop, confirmRepair: selectOnDesktop,
  }, ...args));
  handle(requests.startSession, async (window, harness, choices = undefined, project = undefined) => {
    if (startingSession) throw new Error("A new session is already being started");
    startingSession = true;
    try {
      const frame = window.webContents.mainFrame;
      return await startSessionInWorkspace(native, dataDir, {
        authorized() {
          if (quitState !== "running" || window.isDestroyed()) return false;
          requireMainWindow({sender: window.webContents, senderFrame: frame});
          return true;
        },
        choose: title => chooseFolder(window, title),
        async confirmRepair(options) {
          const {response} = await dialog.showMessageBox(window, {
            ...options,
            type: "warning",
            buttons: ["Cancel", "Choose replacement…"],
            defaultId: 0,
            cancelId: 0,
            noLink: true,
          });
          return response === 1;
        },
      }, harness, choices, project);
    } finally {
      startingSession = false;
    }
  });

  const rendererWebPreferences = {
    session: rendererSession,
    sandbox: true,
    contextIsolation: true,
    nodeIntegration: false,
    webSecurity: true,
    webviewTag: false,
    devTools: false,
    spellcheck: false,
  };

  async function openWindow(): Promise<void> {
    startupStage = 'window-create';
    const restoredMain = placement?.getRestoredPlacement(MAIN_WINDOW_TILE_KEY, MAIN_WINDOW_MIN_SIZE) ?? null;
    const window = new BrowserWindow({
      width: restoredMain ? restoredMain.bounds.width : 1440,
      height: restoredMain ? restoredMain.bounds.height : 900,
      ...(restoredMain ? {x: restoredMain.bounds.x, y: restoredMain.bounds.y} : {}),
      minWidth: restoredMain ? restoredMain.minWidth : MAIN_WINDOW_MIN_SIZE.minWidth,
      minHeight: restoredMain ? restoredMain.minHeight : MAIN_WINDOW_MIN_SIZE.minHeight,
      icon: windowIcon,
      ...titleBarOptions,
      webPreferences: {
        ...rendererWebPreferences,
        preload: join(__dirname, "preload.cjs"),
        additionalArguments: [source ? SOURCE_RENDERER_ARG : `${RENDERER_URL_ARG}${expectedURL}`],
      },
    });
    if (appDetails) window.setAppDetails(appDetails);
    mainWindow = window;
    const contents = window.webContents;
    rendererContents.classify(contents.id, 'main');
    const mainPlacement = placement?.attachMainWindow(window, restoredMain);
    profiles.watchWindow(window);
    bindWindowTheme(window, false, {hasSavedPlacement: () => mainPlacement?.hasSavedOrModified() ?? false});
    bindTerminal(window);
    let dismissed = false;
    window.on("show", () => { dismissed = false; });
    window.on("close", event => {
      if (quitState === "stopped" || closingApproved) return;
      if (quitState === "running" && (background || detached.size > 0)) {
        event.preventDefault();
        dismissed = true;
        window.hide();
        if (background && tray && notify && !trayHintShown) {
          trayHintShown = true;
          notify({title: "OMGUI is still running in the system tray", body: ""});
        }
        return;
      }
      if (quitState === "stopping" || notesClose.request('close', id => sendNotesClose(window, id))) {
        event.preventDefault();
      }
    });
    window.on("closed", () => {
      resetNotesClose();
      closingApproved = false;
      releaseShells(window);
      releasePeers(window);
      mainWindow = undefined;
    });
    if (source) {
      contents.ipc.on(SOURCE_RENDERER_CHANNEL, event => {
        try {
          requireMainWindow(event);
          event.returnValue = expectedURL;
        } catch {
          event.returnValue = null;
        }
      });
    }
    contents.on("render-process-gone", resetNotesClose);
    contents.on("did-start-navigation", details => {
      if (details.isMainFrame && !details.isSameDocument) resetNotesClose();
    });
    const readiness = bridgeRequests.notesCloseReady;
    contents.ipc.on(readiness.channel, (event, ...args: unknown[]) => {
      let registered = false;
      try {
        requireMainWindow(event);
        const [ready] = readiness.parse(args);
        if (ready) notesClose.setReady(true);
        else resetNotesClose();
        registered = true;
      } catch {
      }
      event.returnValue = registered;
    });
    const popupPolicy = tileWindowPolicy();
    const detached = new Set<Tile>();
    const detachedGesture = createDetachedGestureGate();
    let detachedUserTiles = 0;
    const authorize = bridgeRequests.authorizeTileWindow;
    contents.ipc.on(authorize.channel, (event, ...args: unknown[]) => {
      let frameName: string | null = null;
      try {
        requireMainWindow(event);
        const [tile] = authorize.parse(args);
        if (!detached.has(tile)) frameName = popupPolicy.authorize(tile, randomUUID(), performance.now());
      } catch {
      }
      event.returnValue = frameName;
    });
    const detachedGestureRequest = bridgeRequests.detachedGesture;
    contents.ipc.on(detachedGestureRequest.channel, (event, ...args: unknown[]) => {
      let granted = false;
      try {
        requireMainWindow(event);
        const [action] = detachedGestureRequest.parse(args);
        granted = detachedGesture.authorize(action);
      } catch {
      }
      event.returnValue = granted;
    });
    contents.setWindowOpenHandler((details) => {
      const tile = popupPolicy.take(details, performance.now());
      if (!tile || detached.has(tile) || quitState !== "running" || rendererContents.role(contents.id) !== 'main' || contents.mainFrame.url !== expectedURL) {
        return { action: "deny" };
      }
      const tileKey = tilePlacementKey(tile);
      const ownerProfileSlug = placement?.activeProfileSlug() ?? 'default';
      const restoredTile = tileKey
        ? (placement?.getRestoredPlacement(tileKey, DETACHED_WINDOW_MIN_SIZE, ownerProfileSlug) ?? null)
        : null;
      return {
        action: "allow",
        overrideBrowserWindowOptions: {
          width: restoredTile ? restoredTile.bounds.width : 620,
          height: restoredTile ? restoredTile.bounds.height : 600,
          ...(restoredTile ? {x: restoredTile.bounds.x, y: restoredTile.bounds.y} : {}),
          minWidth: restoredTile ? restoredTile.minWidth : DETACHED_WINDOW_MIN_SIZE.minWidth,
          minHeight: restoredTile ? restoredTile.minHeight : DETACHED_WINDOW_MIN_SIZE.minHeight,
          icon: windowIcon,
          webPreferences: rendererWebPreferences,
        },
        createWindow: (options) => {
          const child = new BrowserWindow(options);
          const childContents = child.webContents;
          rendererContents.classify(childContents.id, 'detached');
          if (appDetails) child.setAppDetails(appDetails);
          const childPlacement = tileKey
            ? placement?.attachTileWindow(child, tileKey, ownerProfileSlug, restoredTile)
            : undefined;
          bindWindowTheme(child, true, {hasSavedPlacement: () => childPlacement?.hasSavedOrModified() ?? false});
          childContents.setWindowOpenHandler(() => ({ action: "deny" }));
          detached.add(tile);
          detachedGesture.attach(child, tile);
          const userTile = tile.startsWith("user:");
          if (userTile && ++detachedUserTiles === 1) contents.setBackgroundThrottling(false);
          child.on("closed", () => {
            detached.delete(tile);
            if (userTile && --detachedUserTiles === 0 && !contents.isDestroyed()) contents.setBackgroundThrottling(true);
            if (dismissed && !background && !detached.size && quitState === "running") window.close();
          });
          return childContents;
        },
      };
    });
    startupStage = 'renderer-load';
    await window.loadURL(expectedURL);
  }

  function reopen() {
    if (quitState !== "running") return;
    if (!mainWindow) { void openWindow().catch(failStartup); return; }
    if (mainWindow.isMinimized()) mainWindow.restore();
    mainWindow.show();
    mainWindow.focus();
  }
  function updateTray() {
    if (!background || quitState !== "running") {
      tray?.destroy();
      tray = undefined;
      return;
    }
    try {
      tray = new Tray(windowIcon ?? join(__dirname, "assets", "tray.png"));
      tray.setToolTip("Oh My GUI");
      tray.setContextMenu(Menu.buildFromTemplate([
        {label: "Open Oh My GUI", click: reopen},
        {label: "Quit", click: () => app.quit()},
      ]));
      tray.on("click", reopen);
    } catch (error) {
      tray?.destroy();
      tray = undefined;
      console.warn("Tray unavailable; launch Oh My GUI again to reopen it.", error);
    }
  }
  app.on("second-instance", reopen);
  app.on("activate", reopen);
  updateTray();
  startupStage = 'window-create';
  if (source && process.argv.includes('--omgui-fast-refresh')) {
    startupStage = 'fast-refresh';
    await startRefresh();
    startupStage = 'window-create';
  }
  await openWindow();
}

applyAppIdentity(app);

const launcher = stableLauncher(process.execPath, process.argv.slice(1));
const appDetails = app.isPackaged ? windowAppDetails(process.execPath, launcher) : undefined;

app.on("window-all-closed", () => {
  if (quitOnLastWindowClosed) app.quit();
});
void app.whenReady().then(start).catch(failStartup);
