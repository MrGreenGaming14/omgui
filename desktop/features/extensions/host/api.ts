import type {DesktopHandle} from '../../../app/host/api';
import type {BrowserWindow} from 'electron';
import type {ExtensionManifest, ExtensionState} from '../shared/api';
import type {Request} from '../../../app/shared/request';

export interface HostExtension<Native = never> {
  id: string;
  register(handle: DesktopHandle, native: Native, dataDir: string): void;
  webRequests: readonly Request<unknown[]>[];
}

interface Grants {
  register(manifest: ExtensionManifest, revision: string): Promise<ExtensionState>;
  unregister(id: string): void;
  get(id: string): Promise<ExtensionState>;
  requestGrant(window: BrowserWindow, id: string): Promise<ExtensionState>;
  revoke(id: string): Promise<ExtensionState>;
  subscribe(listener: (state: ExtensionState) => void): () => void;
}

export let grants: Grants;
export function provideGrants(store: Grants) { grants = store; }
