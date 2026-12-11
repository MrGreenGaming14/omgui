import {jamRequests, type JamSnapshot} from '../shared/jam';
import type {DesktopHandle} from './feature-host';

export interface JamNative {
  jamSnapshot(dataDir: string, sessionId: string, revision: string | null, detail: string | null, waitMs: number): Promise<string>;
  jamAction(dataDir: string, sessionId: string, action: string): Promise<void>;
}

export function registerJam(handle: DesktopHandle, native: JamNative, dataDir: string): void {
  handle(jamRequests.jamSnapshot, async (_, sessionId, revision, detail, waitMs) =>
    JSON.parse(await native.jamSnapshot(dataDir, sessionId, revision, detail, waitMs)) as JamSnapshot | null);
  handle(jamRequests.jamAction, (_, sessionId, action) =>
    native.jamAction(dataDir, sessionId, JSON.stringify(action)));
}
