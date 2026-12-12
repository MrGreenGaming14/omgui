import assert from 'node:assert/strict';
import {EventEmitter} from 'node:events';
import {test} from 'node:test';
import type {BrowserWindow} from 'electron';
import type {Request} from '../shared/ipc';
import type {VoiceStatus} from '../shared/voice';
import type {DesktopHandle} from './feature-host';
import {registerVoice, type VoiceNative} from './voice';

function harness(native: VoiceNative) {
  const handlers = new Map<string, (window: BrowserWindow, ...args: unknown[]) => Promise<unknown>>();
  const handle: DesktopHandle = <Args extends unknown[]>(request: Request<Args>, run: (window: BrowserWindow, ...args: Args) => Promise<unknown>) => {
    handlers.set(request.channel, (window, ...args) => run(window, ...request.parse(args)));
  };
  registerVoice(handle, native, '/tmp/omgui-data');
  return (method: string, window: BrowserWindow, ...args: unknown[]) => {
    const handler = handlers.get(`omgui:${method}`);
    assert.ok(handler);
    return handler(window, ...args);
  };
}

function focusedWindow(): BrowserWindow {
  return {isFocused: () => true, webContents: new EventEmitter()} as unknown as BrowserWindow;
}

const session = 'orchard';
const token = '1'.repeat(32);
const ended: VoiceStatus = {
  phase: 'ended', started: true, voice: null, input: 0, output: 0, muted: false, mutePending: false,
  turns: [{role: 'assistant', turn: '1', text: 'Last words', isFinal: true}], error: null,
};

test('a status read failure ends voice and delivers completed speech only to the owning window', async () => {
  const call = harness({
    voiceAvailable: async () => true,
    voiceStart: async () => {},
    voiceStatus: async () => { throw new Error('Status unavailable'); },
    voiceMute: async () => {},
    voiceStop: async () => JSON.stringify(ended),
  });
  const owner = focusedWindow();
  const other = focusedWindow();
  await call('voiceStart', owner, session, token);
  assert.equal(await call('voiceStatus', other, session, token), null);
  assert.deepEqual(await call('voiceStatus', owner, session, token), {...ended, error: 'Status unavailable'});
  assert.equal(await call('voiceStop', owner, session, token), null);
});
