import {parseProjectName} from '../../../app/shared/projectName';
import {parseSessionId} from '../../../app/shared/sessionId';
import {requestsFor} from '../../../app/shared/request';
import type {ProjectDiff} from './projectDiff';

export interface DiffApi {
  projectDiff(session: string, project: string): Promise<ProjectDiff>;
}

const request = requestsFor<DiffApi>();

export const diffRequests = {
  projectDiff: request('projectDiff', 2, ([id, project]) => [parseSessionId(id), parseProjectName(project)]),
};
