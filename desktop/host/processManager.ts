import {createHash} from 'node:crypto';
import {constants} from 'node:fs';
import {access, open, realpath, stat} from 'node:fs/promises';
import {basename, isAbsolute} from 'node:path';
import type {
  BrowserWindow, MessageBoxOptions, MessageBoxReturnValue, OpenDialogOptions, OpenDialogReturnValue,
} from 'electron';
import {
  parseRustSharingStatus,
  parseWorkloadSnapshot,
  parseWorkloadStopTicket,
  processManagerRequests,
} from '../shared/processManager';
import type {DesktopHandle} from './feature-host';

export interface ProcessManagerNative {
  processManagerSnapshot(dataDir: string): Promise<string>;
  processManagerRustStatus(dataDir: string): Promise<string>;
  processManagerRustTrust(dataDir: string, workspace: string, executable: string, sha256: string): Promise<void>;
  processManagerRustRevoke(dataDir: string, workspace: string): Promise<void>;
  processManagerInterrupt(dataDir: string, groupId: string): Promise<void>;
  processManagerPause(dataDir: string, groupId: string): Promise<void>;
  processManagerResume(dataDir: string, groupId: string): Promise<void>;
  processManagerRequestStop(dataDir: string, groupId: string): Promise<string>;
  processManagerConfirmStop(dataDir: string, groupId: string, ticket: string): Promise<void>;
}

interface RustSharingDialogs {
  showOpenDialog(window: BrowserWindow, options: OpenDialogOptions): Promise<OpenDialogReturnValue>;
  showMessageBox(window: BrowserWindow, options: MessageBoxOptions): Promise<MessageBoxReturnValue>;
}

// The native confirmation must show both paths in full, without embedded line
// breaks, bidi overrides or other invisible formatting.
function reviewablePath(path: string): string {
  if (!isAbsolute(path) || path.length > 1024 || /[\p{C}\p{Zl}\p{Zp}]/u.test(path)) {
    throw new Error('This path cannot be displayed safely for review.');
  }
  return path;
}

async function analyzerDigest(path: string): Promise<string> {
  const expected = process.platform === 'win32' ? 'rust-analyzer.exe' : 'rust-analyzer';
  if (basename(path) !== expected) {
    throw new Error(`Choose the toolchain’s ${expected} executable, not a rustup proxy.`);
  }
  await access(path, constants.X_OK);
  const file = await open(path, constants.O_RDONLY | constants.O_NONBLOCK | constants.O_NOFOLLOW);
  try {
    if (!(await file.stat()).isFile()) throw new Error('Choose a regular rust-analyzer executable.');
    const hash = createHash('sha256');
    for await (const chunk of file.createReadStream({autoClose: false})) hash.update(chunk);
    return hash.digest('hex');
  } finally {
    await file.close();
  }
}

interface HostStopTicket {
  window: BrowserWindow;
  groupId: string;
}

const MAX_HOST_TICKETS = 32;

export function registerProcessManager(
  handle: DesktopHandle,
  native: ProcessManagerNative,
  dataDir: string,
  dialogs: RustSharingDialogs,
  isShuttingDown: () => boolean,
): void {
  const stopTickets = new Map<string, HostStopTicket>();
  let reviewing = false;

  async function rustStatus() {
    if (typeof native.processManagerRustStatus !== 'function' ||
        typeof native.processManagerRustTrust !== 'function' || typeof native.processManagerRustRevoke !== 'function') {
      throw new Error('Update the desktop app to a build with Rust sharing support.');
    }
    return parseRustSharingStatus(await native.processManagerRustStatus(dataDir),
      Boolean(process.env.OMGUI_BROKER_RUST_ANALYZER));
  }

  async function review(window: BrowserWindow, action: (current: () => boolean) => Promise<void>) {
    if (reviewing) throw new Error('A Rust sharing review is already open.');
    const contents = window.webContents;
    const frame = contents.mainFrame;
    let navigated = false;
    const invalidate = () => { navigated = true; };
    contents.once('did-start-navigation', invalidate);
    reviewing = true;
    try {
      await action(() => !navigated && !isShuttingDown() && !window.isDestroyed() &&
        !contents.isDestroyed() && contents.mainFrame === frame);
    } finally {
      contents.removeListener('did-start-navigation', invalidate);
      reviewing = false;
    }
  }

  async function choose(window: BrowserWindow, title: string, kind: 'openDirectory' | 'openFile') {
    const choice = await dialogs.showOpenDialog(window, {title, properties: [kind]});
    if (choice.canceled || choice.filePaths.length !== 1) return null;
    return reviewablePath(await realpath(choice.filePaths[0]));
  }

  handle(processManagerRequests.processManagerRustStatus, rustStatus);
  handle(processManagerRequests.processManagerRustTrust, window => review(window, async current => {
    const status = await rustStatus();
    if (status.environmentOverride) throw new Error('Unset OMGUI_BROKER_RUST_ANALYZER and restart before adding trust.');
    if (!current()) return;
    const workspace = await choose(window, 'Choose the Rust workspace to trust', 'openDirectory');
    if (!workspace || !current()) return;
    if (!(await stat(workspace)).isDirectory()) throw new Error('Choose a workspace directory.');
    if (!current()) return;
    const executable = await choose(window, 'Choose the toolchain’s rust-analyzer executable', 'openFile');
    if (!executable || !current()) return;
    const sha256 = await analyzerDigest(executable);
    if (!current()) return;
    const {response} = await dialogs.showMessageBox(window, {
      type: 'warning', message: 'Trust this workspace and executable for Rust sharing?',
      detail: `Workspace: ${workspace}\nExecutable: ${executable}\nSHA-256: ${sha256}\n\n` +
        'Indexing can execute Cargo build scripts and procedural macros. Verify the file and trust the project before continuing. ' +
        'This persists for new eligible sessions until you revoke trust in Process Manager.',
      buttons: ['Cancel', 'Trust and enable'], cancelId: 0, defaultId: 0, noLink: true,
    });
    if (response === 1 && current()) {
      // Native rechecks both canonical paths and the exact digest reviewed above.
      await native.processManagerRustTrust(dataDir, workspace, executable, sha256);
    }
  }));

  handle(processManagerRequests.processManagerRustRevoke, (window, index) => review(window, async current => {
    const status = await rustStatus();
    if (!current()) return;
    const workspace = status.workspaces[index];
    if (!workspace) throw new Error('This workspace is no longer trusted. Refresh Process Manager.');
    const {response} = await dialogs.showMessageBox(window, {
      type: 'warning', message: 'Revoke saved Rust sharing trust?',
      detail: `Workspace: ${reviewablePath(workspace)}\n\n` + (status.environmentOverride
        ? 'The OMGUI_BROKER_RUST_ANALYZER override will still apply.'
        : 'This closes existing shared routes. New sessions will not use this grant.'),
      buttons: ['Cancel', 'Revoke trust'], cancelId: 0, defaultId: 0, noLink: true,
    });
    if (response === 1 && current()) await native.processManagerRustRevoke(dataDir, workspace);
  }));

  function clearTicketsFor(window: BrowserWindow, groupId: string): void {
    for (const [token, entry] of stopTickets) {
      if (entry.window === window && entry.groupId === groupId) {
        stopTickets.delete(token);
      }
    }
  }

  handle(processManagerRequests.processManagerSnapshot, async () =>
    parseWorkloadSnapshot(await native.processManagerSnapshot(dataDir)),
  );

  handle(processManagerRequests.processManagerInterrupt, (_window, groupId) =>
    native.processManagerInterrupt(dataDir, groupId),
  );

  handle(processManagerRequests.processManagerPause, (_window, groupId) =>
    native.processManagerPause(dataDir, groupId),
  );

  handle(processManagerRequests.processManagerResume, (_window, groupId) =>
    native.processManagerResume(dataDir, groupId),
  );

  handle(processManagerRequests.processManagerRequestStop, async (window, groupId) => {
    const ticket = parseWorkloadStopTicket(await native.processManagerRequestStop(dataDir, groupId));
    clearTicketsFor(window, ticket.groupId);
    while (stopTickets.size >= MAX_HOST_TICKETS) {
      const oldest = stopTickets.keys().next().value;
      if (oldest === undefined) break;
      stopTickets.delete(oldest);
    }
    stopTickets.set(ticket.ticket, {window, groupId: ticket.groupId});
    return ticket;
  });

  handle(processManagerRequests.processManagerConfirmStop, async (window, groupId, ticket) => {
    const entry = stopTickets.get(ticket);
    clearTicketsFor(window, groupId);
    if (!entry || entry.window !== window || entry.groupId !== groupId) {
      throw new Error('The force stop confirmation expired. Choose Force Stop again.');
    }
    await native.processManagerConfirmStop(dataDir, groupId, ticket);
  });
}
