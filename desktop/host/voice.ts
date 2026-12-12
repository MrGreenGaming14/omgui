import type {BrowserWindow, WebContents} from 'electron';
import {parseVoiceStatus, voiceRequests, type VoiceStatus} from '../shared/voice';
import type {DesktopHandle} from './feature-host';

export interface VoiceNative {
  voiceAvailable(dataDir: string, session: string): Promise<boolean>;
  voiceStart(dataDir: string, session: string, token: string, sdpOffer?: string): Promise<void>;
  voiceStatus(dataDir: string, session: string, token: string): Promise<string | null | undefined>;
  voiceMute(dataDir: string, session: string, token: string, muted: boolean): Promise<void>;
  voiceStop(dataDir: string, session: string, token: string): Promise<string | null | undefined>;
}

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
      () => null, // Admission failed; the harness never acquired this capture.
    ).finally(() => release(capture));
  }

  handle(voiceRequests.voiceAvailable, (_window, session) => native.voiceAvailable(dataDir, session));

  handle(voiceRequests.voiceStart, async (window, session, token, offer?: string) => {
    // The preload additionally requires an active browser user gesture.
    if (!window.isFocused()) throw new Error('Focus the main desktop window before starting live voice');
    if (owner) throw new Error('The microphone is in use by another session');
    const contents = window.webContents;
    const cleanup = () => {
      // No renderer remains to report failure to. The native stop path reaps
      // the harness if it cannot confirm microphone release.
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

  // Only an accepted live_connect call can authorize one audio-only request.
  return (contents: WebContents) => {
    if (!owner || owner.stopping || owner.microphone !== 'ready' || owner.window.webContents !== contents ||
        !owner.window.isFocused()) return false;
    owner.microphone = 'used';
    return true;
  };
}
