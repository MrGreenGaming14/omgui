import {requestsFor} from '../../../app/shared/request';
import type {SessionActivityApi} from './api';
import {parseSessionId} from '../../../app/shared/sessionId';
import {parseNodeId, parseHarnessId, SESSION_ACTIVITY_MAX_QUESTION_LENGTH} from './sessionActivity';
import {isTimelineRevision} from './sessionTimeline';
import {nonBlankInput} from '../../../app/shared/validation';

const request = requestsFor<SessionActivityApi>({
  activation: {
    harnessesChooseExecutable: 'Changing a harness program requires a user gesture.',
    harnessesResetExecutable: 'Changing a harness program requires a user gesture.',
  },
});

function sessionNode([id, nodeId]: readonly unknown[]): [string, number] {
  return [parseSessionId(id), parseNodeId(nodeId)];
}

function harnessArg([id]: readonly unknown[]): [string] {
  return [parseHarnessId(id)];
}

function parseBtwRecordId(value: unknown): string | null {
  if (value === null) return null;
  if (typeof value !== 'string' || value.length === 0 || value.length > 128 ||
      /[\p{Cc}\uD800-\uDFFF]/u.test(value)) {
    throw new TypeError('Invalid side question record ID');
  }
  return value;
}

export const sessionActivityRequests = {
  sessionActivity: request('sessionActivity', 1, ([id]): [string] => [parseSessionId(id)]),
  sessionAgentTranscript: request('sessionAgentTranscript', 2, sessionNode),
  sessionAgentTranscriptPreview: request('sessionAgentTranscriptPreview', 2, sessionNode),
  sessionAgentDetach: request('sessionAgentDetach', 2, sessionNode),
  sessionJobStop: request('sessionJobStop', 2, sessionNode),
  sessionTimeline: request('sessionTimeline', 2, ([id, revision]): [string, string | null] => {
    if (revision !== null && !isTimelineRevision(revision)) throw new TypeError('Invalid Session Activity revision');
    return [parseSessionId(id), revision];
  }),
  sessionTree: request('sessionTree', 1, ([id]): [string] => [parseSessionId(id)]),
  sessionTreeFork: request('sessionTreeFork', 2, sessionNode),
  sessionTreeRewind: request('sessionTreeRewind', 2, sessionNode),
  sessionBtw: request('sessionBtw', 1, ([id]): [string] => [parseSessionId(id)]),
  sessionBtwAsk: request('sessionBtwAsk', 3, ([id, question, recordId]): [string, string, string | null] => [
    parseSessionId(id),
    nonBlankInput(question, SESSION_ACTIVITY_MAX_QUESTION_LENGTH, 'side question'),
    parseBtwRecordId(recordId),
  ]),
  sessionBtwCancel: request('sessionBtwCancel', 2, ([id, recordId]): [string, string | null] => [
    parseSessionId(id),
    parseBtwRecordId(recordId),
  ]),
  harnessesOverview: request('harnessesOverview', 0, (): [] => []),
  harnessesSetDefault: request('harnessesSetDefault', 1, harnessArg),
  harnessesChooseExecutable: request('harnessesChooseExecutable', 1, harnessArg),
  harnessesResetExecutable: request('harnessesResetExecutable', 1, harnessArg),
};
