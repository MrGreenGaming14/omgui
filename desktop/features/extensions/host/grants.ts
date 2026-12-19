import type {BrowserWindow, Dialog, WebFrameMain} from 'electron';
import type {DesktopHandle} from '../../../app/host/api';
import {provideGrants} from './api';
import {
  applyExtensionStates, extensionRegistry, frameActionOwner, type ExtensionChange, type ExtensionManifest, type ExtensionState,
} from '../shared/api';
import {extensionSettingsRequests as requests} from '../shared/wiring';

export interface ExtensionSettingsNative {
  extensionList(dataDir: string, ids: string[]): Promise<string>;
  extensionSetEnabled(dataDir: string, id: string, enabled: boolean): Promise<void>;
  extensionGrant(dataDir: string, descriptor: string, revision: string, change: ExtensionChange | 'get'): Promise<string>;
  extensionFrameAction(dataDir: string, id: string, tile: string, action: string, payload: string): Promise<string>;
  extensionFrameSource(root: string, id: string, entry: string): Promise<string>;
}

interface Source {descriptor: string; revision: string; generation: number}
type Confirm = (window: BrowserWindow, state: ExtensionState) => Promise<boolean>;

// Only main-process catalog code may register a descriptor. Nothing on the IPC
// surface accepts a manifest, trust assertion, source path or set of grants.
export class GrantStore {
  private readonly sources = new Map<string, Source>();
  private readonly states = new Map<string, ExtensionState>();
  private readonly listeners = new Set<(state: ExtensionState) => void>();
  private readonly editing = new Set<string>();

  constructor(private native: ExtensionSettingsNative, private dataDir: string, private confirm: Confirm, private changed: () => void) {}

  async load() {
    const ids = Array.from(extensionRegistry.all(), item => item.id);
    const states: ExtensionState[] = JSON.parse(await this.native.extensionList(this.dataDir, ids));
    applyExtensionStates(states);
    for (const state of states) this.states.set(state.manifest.id, state);
  }

  list() { return Array.from(this.states.values()); }

  private async read(id: string, source: Source, change: ExtensionChange | 'get') {
    const generation = source.generation;
    const state: ExtensionState = JSON.parse(await this.native.extensionGrant(this.dataDir, source.descriptor, source.revision, change));
    if (this.sources.get(id) !== source) throw new Error('Extension changed while awaiting approval');
    // A catalog read started before revocation must not publish the old grant.
    if (generation !== source.generation) return this.states.get(id)!;
    if (change !== 'get') source.generation++;
    const previous = this.states.get(id);
    if (change !== 'get' || !previous || previous.revision !== state.revision || previous.enabled !== state.enabled ||
        previous.approved !== state.approved) {
      this.states.set(id, state);
      this.changed();
      for (const listener of this.listeners) listener(state);
    }
    return state;
  }

  async register(manifest: ExtensionManifest, revision: string) {
    const {id} = manifest;
    if (extensionRegistry.get(id) || manifest.trust === 'bundled') throw new Error('Reserved extension id or provenance');
    const descriptor = JSON.stringify(manifest);
    let source = this.sources.get(id);
    if (!source || source.descriptor !== descriptor || source.revision !== revision) {
      source = {descriptor, revision, generation: 0};
      this.sources.set(id, source);
      this.states.delete(id);
    }
    return this.read(id, source, 'get');
  }

  unregister(id: string) {
    if (this.sources.delete(id)) {
      this.states.delete(id);
      this.changed();
    }
  }

  async get(id: string) {
    const source = this.sources.get(id);
    if (source) return this.read(id, source, 'get');
    const state = this.states.get(id);
    if (!state) throw new Error('Unknown extension');
    return state;
  }

  subscribe(listener: (state: ExtensionState) => void) {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  }

  async requestGrant(window: BrowserWindow, id: string) {
    return this.change(window, id, this.sources.get(id)?.revision ?? '', 'approve');
  }

  async revoke(id: string) {
    return this.change(null, id, this.sources.get(id)?.revision ?? '', 'revoke');
  }

  async change(window: BrowserWindow | null, id: string, revision: string, change: ExtensionChange) {
    if (this.editing.has(id)) throw new Error('An extension change is already pending');
    this.editing.add(id);
    try {
      const source = this.sources.get(id);
      const state = await this.get(id);
      if (state.revision !== revision) throw new Error('Extension changed. Review its permissions again.');
      if (!source) {
        if (change !== 'enable' && change !== 'disable') throw new Error('Bundled permissions are fixed');
        const enabled = change === 'enable';
        await this.native.extensionSetEnabled(this.dataDir, id, enabled);
        extensionRegistry.setEnabled(id, enabled);
        const updated = {...state, enabled};
        this.states.set(id, updated);
        this.changed();
        return updated;
      }
      const missing = state.manifest.permissions.some(cap => !state.granted.includes(cap));
      if (change === 'approve' || (change === 'enable' && state.manifest.trust === 'local' && missing)) {
        if (!window) throw new Error('Approval requires a desktop window');
        if (!await this.confirm(window, state)) return state;
        change = 'approve';
      }
      if (this.sources.get(id) !== source) throw new Error('Extension changed while awaiting approval');
      return await this.read(id, source, change);
    } finally {
      this.editing.delete(id);
    }
  }
}

export async function registerExtensionSettings(handle: DesktopHandle, native: ExtensionSettingsNative, dataDir: string,
  dialog: Pick<Dialog, 'showMessageBox'>, requireOwner: (window: BrowserWindow, frame: WebFrameMain) => void, changed: () => void) {
  const store = new GrantStore(native, dataDir, async (window, {manifest, granted}) => {
    const frame = window.webContents.mainFrame;
    requireOwner(window, frame);
    const {response} = await dialog.showMessageBox(window, {
      type: 'warning', title: 'Extension permissions', message: `Allow ${manifest.id} to use these permissions?`,
      detail: [manifest.trust + ' extension', ...manifest.permissions.filter(cap => !granted.includes(cap))].join('\n'),
      buttons: ['Cancel', 'Allow and enable'], defaultId: 0, cancelId: 0, noLink: true,
    });
    if (response !== 1 || window.isDestroyed()) return false;
    requireOwner(window, frame);
    return true;
  }, changed);
  await store.load();
  provideGrants(store);
  handle(requests.extensionList, async () => store.list());
  handle(requests.extensionChange, (window, id, revision, change) => store.change(window, id, revision, change));
  handle(requests.extensionFrameAction, async (_, tile, action, payload) => {
    const owner = frameActionOwner(tile, action);
    return JSON.parse(await native.extensionFrameAction(dataDir, owner, tile, action, payload));
  });
}
