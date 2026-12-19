import {extensionRegistry, type ExtensionManifest} from '../../extensions/shared/api';
import manifest from './extension.json';
import type {JamAction, JamApi} from './api';
import {parseSessionId} from '../../../app/shared/sessionId';
import {requestsFor} from '../../../app/shared/request';
import {jamLibraryRequest} from './jamLibrary';

function text(value: unknown, max: number) {
  if (typeof value !== 'string' || value.length > max || /[\0\uD800-\uDFFF]/u.test(value)) {
    throw new TypeError('Invalid Jam text');
  }
  return value;
}

function ids(value: unknown) {
  if (!Array.isArray(value) || value.length > 65_536) throw new TypeError('Invalid Jam IDs');
  return Array.from(value, id => text(id, 256));
}

function parseAction(value: unknown): JamAction {
  if (!value || typeof value !== 'object') throw new TypeError('Invalid Jam action');
  const action = value as Record<string, unknown>;
  const {kind} = action;
  switch (kind) {
    case 'post': return {kind, channel: text(action.channel, 1024), title: text(action.title, 200), body: text(action.body, 8192)};
    case 'reply': return {kind, post: text(action.post, 256), body: text(action.body, 8192)};
    case 'read': return {kind, ids: ids(action.ids)};
    case 'channel': return {kind, name: text(action.name, 1024), members: ids(action.members)};
    case 'place': {
      const {position} = action;
      if (!Array.isArray(position) || position.length !== 2 || !position.every(Number.isFinite)) {
        throw new TypeError('Invalid Jam node position');
      }
      return {kind, run: parseSessionId(action.run), node: text(action.node, 4096), position: [position[0], position[1]]};
    }
    case 'resetLayout': return {kind, run: parseSessionId(action.run)};
    case 'pause': case 'resume': case 'cancel': case 'rerun': return {kind, run: parseSessionId(action.run)};
    case 'review': {
      const {token, allow} = action;
      if (typeof token !== 'string' || !/^[a-f0-9]{16}$/.test(token) || typeof allow !== 'boolean') {
        throw new TypeError('Invalid Jam program review');
      }
      return {kind, run: parseSessionId(action.run), path: text(action.path, 16384), token, allow};
    }
    case 'resolve': {
      const run = parseSessionId(action.run);
      const {incident, action: resolution, outcome} = action;
      if (typeof incident !== 'number' || !Number.isInteger(incident) || incident < 1 || incident > 1_000_000) {
        throw new TypeError('Invalid Jam incident ID');
      }
      if (resolution !== 'retry' && resolution !== 'skip' && resolution !== 'fail') {
        throw new TypeError('Invalid Jam incident resolution');
      }
      return {kind, run, incident, action: resolution, ...(outcome === undefined ? {} : {outcome: text(outcome, 256)})};
    }
    default: throw new TypeError('Unknown Jam action');
  }
}

function waitTime(value: unknown) {
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0 || value > 30_000) {
    throw new TypeError('Invalid Jam wait');
  }
  return value;
}

const request = requestsFor<JamApi>();

const requests = {
  jamLibrary: jamLibraryRequest,
  jamReviews: request('jamReviews', 3, ([sessionId, revision, waitMs]) => {
    if (revision !== null && (typeof revision !== 'string' || !/^$|^[A-Za-z0-9_.-]{1,128}:[0-9]{1,20}$/.test(revision))) {
      throw new TypeError('Invalid Jam program revision');
    }
    return [parseSessionId(sessionId), revision, waitTime(waitMs)];
  }),
  jamSnapshot: request('jamSnapshot', 4, ([sessionId, revision, detail, waitMs]) => {
    if (revision !== null && (typeof revision !== 'string' || !/^$|^[A-Za-z0-9_.-]{1,128}:[0-9]{1,20}:[0-9]{1,20}$/.test(revision))) {
      throw new TypeError('Invalid Jam revision');
    }
    return [parseSessionId(sessionId), revision, detail === null ? null : parseSessionId(detail), waitTime(waitMs)];
  }),
  jamAction: request('jamAction', 2, ([sessionId, action]) => [parseSessionId(sessionId), parseAction(action)],
    ([, action], hasGesture) => {
      if (action.kind === 'review') extensionRegistry.requireGesture(manifest.id, 'jamReview', hasGesture);
    }),
};

export const jamExtension = {manifest: manifest as ExtensionManifest, requests};
