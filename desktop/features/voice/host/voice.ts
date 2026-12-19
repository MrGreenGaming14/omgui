import type {VoiceNative} from './api';
import type {BrowserWindow, WebContents} from 'electron';
import {parseVoiceStatus, type VoiceStatus} from '../shared/api';
import {voiceRequests} from '../shared/wiring';
import type {ClientHandle, DesktopHandle} from '../../../app/host/api';

interface Owner {
  window: BrowserWindow;
  session: string;
  token: string;
  admitted: Promise<void>;
  microphone: 'native' | 'pending' | 'ready' | 'used';
  stopping?: Promise<VoiceStatus | null>;
  detach(): void;
}

export function registerVoice(handle: DesktopHandle, native: VoiceNative, dataDir: string) {
  let owner: Owner | undefined;

  function find(window: BrowserWindow, session: string, token: string) {
    return owner?.window === window && owner.session === session && owner.token === token ? owner : undefined;
  }

  function release(capture: Owner): void {
    capture.detach();
    if (owner === capture) owner = undefined;
  }

  function stop(capture: Owner): Promise<VoiceStatus | null> {
    return capture.stopping ??= capture.admitted.then(
      async () => parseVoiceStatus(await native.voiceStop(dataDir, capture.session, capture.token)),
      () => null,
    ).finally(() => release(capture));
  }

  handle(voiceRequests.voiceAvailable, (_window, session) => native.voiceAvailable(dataDir, session));

  handle(voiceRequests.voiceStart, async (window, session, token, offer?: string) => {
    if (!window.isFocused()) throw new Error('Focus the main desktop window before starting live voice');
    if (owner) throw new Error('The microphone is in use by another session');
    const contents = window.webContents;
    const cleanup = () => {
      void stop(capture).catch(() => {});
    };
    const navigate = ({isMainFrame, isSameDocument}: {isMainFrame: boolean; isSameDocument: boolean}) => {
      if (isMainFrame && !isSameDocument) cleanup();
    };
    const capture: Owner = {
      window, session, token,
      microphone: offer ? 'pending' : 'native',
      admitted: Promise.resolve().then(() => native.voiceStart(dataDir, session, token, offer)),
      detach() {
        contents.removeListener('render-process-gone', cleanup);
        contents.removeListener('destroyed', cleanup);
        contents.removeListener('did-start-navigation', navigate);
      },
    };
    owner = capture;
    contents.once('render-process-gone', cleanup);
    contents.once('destroyed', cleanup);
    contents.on('did-start-navigation', navigate);
    try {
      await capture.admitted;
    } catch (error) {
      release(capture);
      throw error;
    }
  });

  handle(voiceRequests.voiceStatus, async (window, session, token) => {
    const capture = find(window, session, token);
    if (!capture) return null;
    await capture.admitted;
    try {
      const status = parseVoiceStatus(await native.voiceStatus(dataDir, session, token));
      if (!status || status.phase === 'ended') release(capture);
      else if (status.sdpAnswer && capture.microphone === 'pending') capture.microphone = 'ready';
      return status;
    } catch (error) {
      const ended = await stop(capture);
      if (ended) return {...ended, error: ended.error ?? (error instanceof Error ? error.message : String(error))};
      throw error;
    }
  });

  handle(voiceRequests.voiceMute, async (window, session, token, muted) => {
    const capture = find(window, session, token);
    if (!capture || capture.stopping) throw new Error('Live voice has ended');
    await capture.admitted;
    if (capture.stopping) throw new Error('Live voice is ending');
    await native.voiceMute(dataDir, session, token, muted);
  });

  handle(voiceRequests.voiceStop, async (window, session, token) => {
    const capture = find(window, session, token);
    return capture ? stop(capture) : null;
  });

  return (contents: WebContents) => {
    if (!owner || owner.stopping || owner.microphone !== 'ready' || owner.window.webContents !== contents ||
        !owner.window.isFocused()) return false;
    owner.microphone = 'used';
    return true;
  };
}

export function registerBrowserVoice(register: ClientHandle, native: VoiceNative, dataDir: string) {
  const voices = new WeakMap<object, {session: string; token: string; ready: Promise<void>}>();
  register(voiceRequests.voiceStart, async (client, session, token, offer?: string) => {
    if (!offer) throw new Error('Live voice in a browser requires a WebRTC connection.');
    if (voices.has(client)) throw new Error('Live voice is already in use.');
    const ready = native.voiceStart(dataDir, session, token, offer);
    voices.set(client, {session, token, ready});
    try { await ready; } catch (error) { voices.delete(client); throw error; }
  });
  function voice(client: object, session: string, token: string) {
    const capture = voices.get(client);
    if (!capture || capture.session !== session || capture.token !== token) throw new Error('Live voice has ended.');
    return capture.ready;
  }
  register(voiceRequests.voiceStatus, async (client, session, token) => {
    await voice(client, session, token);
    const status = parseVoiceStatus(await native.voiceStatus(dataDir, session, token));
    if (!status || status.phase === 'ended') voices.delete(client);
    return status;
  });
  register(voiceRequests.voiceMute, async (client, session, token, muted) => {
    await voice(client, session, token);
    return native.voiceMute(dataDir, session, token, muted);
  });
  register(voiceRequests.voiceStop, async (client, session, token) => {
    await voice(client, session, token);
    voices.delete(client);
    return parseVoiceStatus(await native.voiceStop(dataDir, session, token));
  });
  return (client: object) => {
    const capture = voices.get(client);
    voices.delete(client);
    if (capture) void capture.ready.then(() => native.voiceStop(dataDir, capture.session, capture.token)).catch(() => {});
  };
}
