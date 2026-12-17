import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import type {BrowserWindow} from 'electron';
import {features} from '../../../app/shared/features';
import {requests} from '../../../app/shared/ipc';
import {webActions} from './webActions';

function setup() {
  const answer = mock.fn(async (..._args: unknown[]) => {});
  const native = {answer} as unknown as Parameters<typeof webActions>[0];
  const actions = webActions(native, '/data', () => ({}) as BrowserWindow, async () => false);
  return {actions, answer};
}

test('browser answers reach native as non-local so local-only cards stay on the desktop', async () => {
  const {actions, answer} = setup();
  const desktop = mock.fn(async () => {});
  actions.share(requests.answer, desktop as never);
  await actions.invoke({}, requests.answer.channel, ['session-1', '7', ['allow_once'], '']);
  assert.deepEqual(answer.mock.calls.map(call => call.arguments), [['/data', 'session-1', '7', ['allow_once'], '', false]]);
  assert.equal(desktop.mock.callCount(), 0);
});

test('browser input to Docker surfaces is refused while other surfaces still receive it', async () => {
  const {actions} = setup();
  const run = mock.fn(async () => {});
  actions.share(features.surfacesInput, run as never);
  const input = {kind: 'mouseMove', x: 1, y: 2};
  await assert.rejects(actions.invoke({}, features.surfacesInput.channel, ['s1', 'surface://docker/exec/abc', input]), /desktop computer/);
  assert.equal(run.mock.callCount(), 0);
  await actions.invoke({}, features.surfacesInput.channel, ['s1', 'surface://browser/1', input]);
  assert.equal(run.mock.callCount(), 1);
});
