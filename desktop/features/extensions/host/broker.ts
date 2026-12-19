import type {BrowserWindow, Dialog, WebFrameMain} from 'electron';
import type {RpcResponse} from '../shared/api';
import {grants, type WorkerNative} from './api';

export function workerBroker(native: WorkerNative, dataDir: string, dialog: Dialog, closing: () => boolean,
  checkFrame: (window: BrowserWindow, frame: WebFrameMain) => void) {
  let reviewing = false;
  return {
    // Native code resolves the owner from the active profile and revalidates
    // its revision and grants. Never accept authority in the posted frame.
    async rpc(_window: BrowserWindow, instance: string, revision: string, frame: string): Promise<RpcResponse> {
      return JSON.parse(await native.userTileRpc(dataDir, instance, revision, frame));
    },
    async action(window: BrowserWindow, owner: string, instance: string, revision: string, session: string, cmd: string) {
      if (reviewing || closing() || window.isDestroyed()) throw new Error('Command review unavailable');
      reviewing = true;
      try {
        const frame = window.webContents.mainFrame;
        const state = await grants.get(owner);
        if (state.revision !== revision || !state.enabled || !state.granted.includes('exec.gated')) {
          throw new Error('Command execution is not granted for this tile');
        }
        checkFrame(window, frame);
        const {response} = await dialog.showMessageBox(window, {
          type: 'warning', title: 'Review tile command', message: `Run a shell command for session ${session}?`,
          detail: `Extension: ${owner}\nCommand: ${cmd}`, buttons: ['Cancel', 'Run command'], defaultId: 0, cancelId: 0, noLink: true,
        });
        if (response !== 1 || closing() || window.isDestroyed()) throw new Error('Command cancelled');
        checkFrame(window, frame);
        return JSON.parse(await native.userTileAction(dataDir, instance, revision, session, cmd));
      } finally {
        reviewing = false;
      }
    },
  };
}
