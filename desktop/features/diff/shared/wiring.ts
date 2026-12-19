import {requestsFor} from '../../../app/shared/request';
import type {DiffApi} from './api';
import {parseSessionId} from '../../../app/shared/sessionId';
import {parseProjectName} from '../../../app/shared/projectName';

const request = requestsFor<DiffApi>();

export const diffRequests = {
  projectDiff: request('projectDiff', 2, ([id, project]) => [parseSessionId(id), parseProjectName(project)]),
};
