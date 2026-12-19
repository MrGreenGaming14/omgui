import type {DesktopHandle} from '../../../app/host/api';
import type {Request} from '../../../app/shared/request';
import type * as Electron from 'electron';
import type {RpcResponse} from '../shared/api';

export interface WorkerNative {
  userTileRpc(dataDir: string, instance: string, revision: string, frame: string): Promise<string>;
  userTileAction(dataDir: string, instance: string, revision: string, session: string, cmd: string): Promise<string>;
  retireUserTile(dataDir: string, owner: string): Promise<void>;
}

export type WorkerBroker = (native: WorkerNative, dataDir: string, dialog: Electron.Dialog, closing: () => boolean,
  checkFrame: (window: Electron.BrowserWindow, frame: Electron.WebFrameMain) => void) => {
    rpc(window: Electron.BrowserWindow, instance: string, revision: string, frame: string): Promise<RpcResponse>;
    action(window: Electron.BrowserWindow, owner: string, instance: string, revision: string, session: string, cmd: string): Promise<unknown>;
  };

export interface HostExtension<Native = never> {
  id: string;
  register(handle: DesktopHandle, native: Native, dataDir: string): void;
  webRequests: readonly Request<unknown[]>[];
}
