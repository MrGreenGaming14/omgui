import type {DesktopHandle} from '../../../app/host/api';
import {sessionControlsRequests} from '../shared/wiring';
import type {SessionControlState} from '../shared/api';

export interface SessionControlsNative {
  sessionControls(dataDir: string, session: string | null, harness: string | null, catalog: boolean, project: string | null): Promise<string>;
  sessionControlsSet(dataDir: string, session: string, selection: string): Promise<string | null | undefined>;
}

export function registerSessionControls(handle: DesktopHandle, native: SessionControlsNative, dataDir: string) {
  handle(sessionControlsRequests.sessionControls, async (_window, session, harness, catalog, project) =>
    JSON.parse(await native.sessionControls(dataDir, session, harness, catalog, project)) as SessionControlState);
  handle(sessionControlsRequests.sessionControlsSet, async (_window, session, selection) =>
    (await native.sessionControlsSet(dataDir, session, JSON.stringify(selection))) ?? null);
}
