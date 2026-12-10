import { app, BrowserWindow, dialog, ipcMain, session } from "electron";
import { createRequire } from "node:module";
import { isAbsolute, join, relative, sep } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import {
  assertRendererSender, parseHarnesses, parseSessionId, parseSessionRows, parseTranscript, requests, type Request,
} from "../shared/ipc";
import { resolveDataDir } from "./data-dir";

interface NativeBinding {
  listSessions(dataDir: string): Promise<string>;
  transcript(dataDir: string, id: string): Promise<string>;
  harnesses(dataDir: string): Promise<string>;
  startSession(dataDir: string, harness: string, cwd: string): Promise<string>;
  send(dataDir: string, id: string, text: string): Promise<void>;
  interrupt(dataDir: string, id: string): Promise<void>;
  answer(dataDir: string, id: string, decision: string, values: string[], reason: string): Promise<void>;
  shutdown?(dataDir: string): Promise<void>;
}

function isRendererAsset(rawURL: string, rendererDir: string): boolean {
  try {
    const url = new URL(rawURL);
    if (url.protocol !== "file:" || url.hostname) return false;
    const path = relative(rendererDir, fileURLToPath(url));
    return path !== "" && path !== ".." && !path.startsWith(`..${sep}`) && !isAbsolute(path);
  } catch {
    return false;
  }
}

function failStartup(error: unknown): void {
  console.error("Unable to start Oh My GUI Desktop:", error);
  app.exit(1);
}

async function start(): Promise<void> {
  const rendererDir = join(__dirname, "renderer");
  const entryURL = pathToFileURL(join(rendererDir, "index.html"));
  if (entryURL.hostname) throw new Error("The desktop package must be on a local filesystem");
  const expectedURL = entryURL.href;
  const dataDir = resolveDataDir();
  const requireNative = createRequire(__filename);
  const native = requireNative(join(__dirname, "..", "native", "omgui_app.node")) as NativeBinding;
  for (const method of ["listSessions", "transcript", "harnesses", "startSession", "send", "interrupt", "answer"] as const) {
    if (typeof native[method] !== "function") throw new Error(`Native binding does not export ${method}`);
  }

  let quitState: "running" | "stopping" | "stopped" = "running";
  const shutdown = native.shutdown;
  app.on("before-quit", (event) => {
    if (quitState === "stopped" || typeof shutdown !== "function") {
      quitState = "stopped";
      return;
    }
    event.preventDefault();
    if (quitState === "stopping") return;
    quitState = "stopping";
    void (async () => {
      try {
        await shutdown(dataDir);
      } catch (error) {
        console.error("Unable to shut down Oh My GUI Desktop:", error);
        app.exit(1);
        return;
      }
      quitState = "stopped";
      app.quit();
    })();
  });

  const rendererSession = session.fromPartition("omgui-desktop", { cache: false });
  rendererSession.setPermissionCheckHandler(() => false);
  rendererSession.setPermissionRequestHandler((_contents, _permission, callback) => callback(false));
  rendererSession.setDevicePermissionHandler(() => false);
  rendererSession.on("will-download", (event) => event.preventDefault());
  rendererSession.webRequest.onBeforeRequest(({ url, resourceType }, callback) => {
    const allowed = resourceType === "mainFrame"
      ? url === expectedURL
      : resourceType !== "subFrame" && isRendererAsset(url, rendererDir);
    callback({ cancel: !allowed });
  });

  let mainWindow: BrowserWindow | undefined;
  function handle<Args extends unknown[]>(
    request: Request<Args>,
    run: (window: BrowserWindow, ...args: Args) => Promise<unknown>,
  ): void {
    ipcMain.handle(request.channel, (event, ...args: unknown[]) => {
      const window = mainWindow;
      if (!window || window.isDestroyed()) throw new Error("Unauthorized desktop IPC sender");
      const contents = window.webContents;
      const frame = event.senderFrame;
      const senderIsMainFrame = !contents.isDestroyed() && event.sender === contents && frame === contents.mainFrame;
      assertRendererSender(senderIsMainFrame, frame?.url, expectedURL);
      if (quitState !== "running") throw new Error("Oh My GUI Desktop is shutting down");
      return run(window, ...request.parse(args));
    });
  }

  handle(requests.listSessions, async () => parseSessionRows(await native.listSessions(dataDir)));
  handle(requests.transcript, async (_window, id) => parseTranscript(await native.transcript(dataDir, id)));
  handle(requests.harnesses, async () => parseHarnesses(await native.harnesses(dataDir)));
  handle(requests.send, (_window, id, text) => native.send(dataDir, id, text));
  handle(requests.interrupt, (_window, id) => native.interrupt(dataDir, id));
  handle(requests.answer, (_window, id, decision, values, reason) => native.answer(dataDir, id, decision, values, reason));

  let startingSession = false;
  handle(requests.startSession, async (window, harness) => {
    if (startingSession) throw new Error("A new session is already being started");
    startingSession = true;
    try {
      const { canceled, filePaths: [cwd] } = await dialog.showOpenDialog(window, {
        title: "Choose a project folder",
        properties: ["openDirectory"],
      });
      if (canceled || !cwd || quitState !== "running" || window.isDestroyed()) return "";
      return parseSessionId(await native.startSession(dataDir, harness, cwd));
    } finally {
      startingSession = false;
    }
  });

  async function openWindow(): Promise<void> {
    const window = new BrowserWindow({
      width: 1440,
      height: 900,
      minWidth: 360,
      minHeight: 280,
      webPreferences: {
        preload: join(__dirname, "preload.cjs"),
        session: rendererSession,
        sandbox: true,
        contextIsolation: true,
        nodeIntegration: false,
        webSecurity: true,
        webviewTag: false,
        devTools: false,
        spellcheck: false,
      },
    });
    mainWindow = window;
    window.on("closed", () => { mainWindow = undefined; });
    const contents = window.webContents;
    contents.on("will-frame-navigate", (event) => event.preventDefault());
    contents.on("will-redirect", (event) => event.preventDefault());
    contents.on("will-attach-webview", (event) => event.preventDefault());
    contents.setWindowOpenHandler(() => ({ action: "deny" }));
    await window.loadURL(expectedURL);
  }

  app.on("activate", () => {
    if (!mainWindow && quitState === "running") void openWindow().catch(failStartup);
  });
  await openWindow();
}

app.on("window-all-closed", () => {
  if (process.platform !== "darwin") app.quit();
});
void app.whenReady().then(start).catch(failStartup);
