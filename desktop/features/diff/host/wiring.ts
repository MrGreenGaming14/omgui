import type {DesktopHandle} from '../../../app/host/api';
import {diffRequests} from '../shared/wiring';
import {readProjectDiff, type DiffProjectFs} from './projectDiff';

export type {DiffProjectFs};

export function registerDiff(handle: DesktopHandle, native: DiffProjectFs,
  root: (session: string, project: string) => Promise<string>) {
  handle(diffRequests.projectDiff, async (_, session, project) => readProjectDiff(await root(session, project), native));
}
