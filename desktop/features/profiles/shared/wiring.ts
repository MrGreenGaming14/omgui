import {requestsFor} from '../../../app/shared/request';
import type {ProfilesApi, CreateProfileInput, SaveButtonInput, BarEditInput, ProfileLayout, ProfileButtonContext} from './api';
import {exactRecord as hasExactKeys, record} from '../../../app/shared/validation';
import {
  parseProfileName, parseProfileSlug, parseProfileLayout, parseControlId, parseButton, parsePlace, MAX_ACTIONS,
  parseProfileButtonContext, parsePlanId,
} from './profiles';

const request = requestsFor<ProfilesApi>({
  gesture: {
    profilesExport: 'Exporting a profile requires a user gesture.',
    profilesImport: 'Importing a profile requires a user gesture.',
    profilesOpenFolder: 'Opening the profile folder requires a user gesture.',
    profilesDelete: 'Deleting a profile requires a user gesture.',
    profilesPrepareButton: 'Running a profile button requires a user gesture.',
  },
});

function parseCreateProfileInput(value: unknown): CreateProfileInput {
  const obj = hasExactKeys(value, ['name', 'sourceSlug', 'chatFirstPreview'], 'Invalid create profile input', 'layout');
  if (typeof obj.chatFirstPreview !== 'boolean') throw new TypeError('Invalid chat-first preview flag');
  const result: CreateProfileInput = {
    name: parseProfileName(obj.name),
    sourceSlug: parseProfileSlug(obj.sourceSlug),
    chatFirstPreview: obj.chatFirstPreview,
  };
  if (obj.layout !== undefined) result.layout = parseProfileLayout(obj.layout);
  return result;
}

function parseSaveButtonInput(value: unknown): SaveButtonInput {
  const {previousId, button, bars} = hasExactKeys(value, ['previousId', 'button', 'bars'], 'Invalid button edit');
  if (!Array.isArray(bars) || bars.length > 64) throw new TypeError('Invalid bar membership');
  return {
    previousId: previousId === null ? null : parseControlId(previousId, 'button'),
    button: parseButton(button, false),
    bars: bars.map(bar => parseControlId(bar, 'bar')),
  };
}

function parseBarEditInput(value: unknown): BarEditInput {
  const obj = record(value, 'bar edit');
  if (obj.kind === 'remove') {
    const {id} = hasExactKeys(obj, ['kind', 'id'], 'Invalid bar removal');
    return {kind: 'remove', id: parseControlId(id, 'bar')};
  }
  if (obj.kind === 'add' || obj.kind === 'move') {
    const {kind, id, place} = hasExactKeys(obj, ['kind', 'id', 'place'], 'Invalid bar edit');
    return {kind: kind as 'add' | 'move', id: parseControlId(id, 'bar'), place: parsePlace(place)};
  }
  throw new TypeError('Invalid bar edit');
}

function parseActionIndex(value: unknown): number {
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0 || value >= MAX_ACTIONS) {
    throw new TypeError('Invalid button action index');
  }
  return value;
}

export const profilesRequests = {
  profilesSnapshot: request('profilesSnapshot', 0, (): [] => []),
  profilesSwitch: request('profilesSwitch', 1, ([slug]): [string] => [parseProfileSlug(slug)]),
  profilesCreate: request('profilesCreate', 1, ([input]): [CreateProfileInput] => [parseCreateProfileInput(input)]),
  profilesRename: request('profilesRename', 2, ([slug, name]): [string, string] => [parseProfileSlug(slug), parseProfileName(name)]),
  profilesDelete: request('profilesDelete', 1, ([slug]): [string] => [parseProfileSlug(slug)]),
  profilesSaveLayout: request('profilesSaveLayout', 1, ([layout]): [ProfileLayout] => [parseProfileLayout(layout)]),
  profilesExport: request('profilesExport', 1, ([slug]): [string] => [parseProfileSlug(slug)]),
  profilesImport: request('profilesImport', 0, (): [] => []),
  profilesOpenFolder: request('profilesOpenFolder', 0, (): [] => []),
  profilesSaveButton: request('profilesSaveButton', 1, ([input]): [SaveButtonInput] => [parseSaveButtonInput(input)]),
  profilesDeleteButton: request('profilesDeleteButton', 1, ([id]): [string] => [parseControlId(id, 'button')]),
  profilesSaveBar: request('profilesSaveBar', 1, ([input]): [BarEditInput] => [parseBarEditInput(input)]),
  profilesPrepareButton: request('profilesPrepareButton', 3, ([slug, id, context]): [string, string, ProfileButtonContext] => [
    parseProfileSlug(slug), parseControlId(id, 'button'), parseProfileButtonContext(context),
  ]),
  profilesConfirmButton: request('profilesConfirmButton', 1, ([planId]): [string] => [parsePlanId(planId)]),
  profilesRunButtonShell: request('profilesRunButtonShell', 2, ([planId, index]): [string, number] => [
    parsePlanId(planId), parseActionIndex(index),
  ]),
  profilesFinishButton: request('profilesFinishButton', 1, ([planId]): [string] => [parsePlanId(planId)]),
};
