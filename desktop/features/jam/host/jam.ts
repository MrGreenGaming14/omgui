import {jamExtension} from '../shared/wiring';
import type {JamReviews, JamSnapshot, JamLibraryResult} from '../shared/api';
import type {DesktopHandle} from '../../../app/host/api';

export interface JamNative {
  jamLibrary(dataDir: string, sessionId: string, request: string): Promise<string>;
  jamSnapshot(dataDir: string, sessionId: string, revision: string | null, detail: string | null, waitMs: number, reviewsOnly?: boolean): Promise<string>;
  jamAction(dataDir: string, sessionId: string, action: string): Promise<void>;
}

export function registerJam(handle: DesktopHandle, native: JamNative, dataDir: string): void {
  const {requests: jamRequests} = jamExtension;
  handle(jamRequests.jamLibrary, async (_, sessionId, request) =>
    JSON.parse(await native.jamLibrary(dataDir, sessionId, JSON.stringify(request))) as JamLibraryResult);
  handle(jamRequests.jamReviews, async (_, sessionId, revision, waitMs) =>
    JSON.parse(await native.jamSnapshot(dataDir, sessionId, revision, null, waitMs, true)) as JamReviews | null);
  handle(jamRequests.jamSnapshot, async (_, sessionId, revision, detail, waitMs) =>
    JSON.parse(await native.jamSnapshot(dataDir, sessionId, revision, detail, waitMs)) as JamSnapshot | null);
  handle(jamRequests.jamAction, (_, sessionId, action) =>
    native.jamAction(dataDir, sessionId, JSON.stringify(action)));
}
