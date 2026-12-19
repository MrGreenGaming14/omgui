import {client} from './client';
import {useSlots} from '../../../app/shared/slots';
import {createContext, useCallback, useContext, useSyncExternalStore, type ReactNode, useEffect, useLayoutEffect, useRef, useState} from 'react';
import {createPortal} from 'react-dom';
import {Button} from '@astryxdesign/core/Button';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';
import {HStack} from '@astryxdesign/core/Layout';
import {ComposerIcon} from '../../../ui/ComposerIcons';
import type {VoiceSignal} from '../../composer/renderer/api';
import {useGlowSettings} from '../../preferences/renderer/api';
import {Text} from '@astryxdesign/core/Text';
import type {VoicePhase, VoiceStatus} from '../shared/api';
import {createVoiceTranscriptStore, type VoiceTranscriptStore} from './liveVoiceTranscript';
import {VoicePeer} from './voicePeer';
import './liveVoice.css';

const labels: Record<Exclude<VoicePhase, 'ended'>, string> = {
  connecting: 'Connecting…',
  listening: 'Listening…',
  working: 'Thinking…',
  speaking: 'Speaking…',
  muted: 'Muted',
  error: 'Live voice has a problem',
  stopping: 'Ending live voice…',
};

interface Capture {
  token: string;
  startedAt: number;
  after: string | undefined;
  reported: boolean;
  reading?: Promise<void>;
  stopping: boolean;
  muting: boolean;
  timer?: number;
  peer?: VoicePeer;
  muteRevision: number;
}

function message(error: unknown, fallback: string): string {
  if (!(error instanceof Error)) return fallback;
  return error.message.replace(/^Error invoking remote method '[^']+': (?:Error: )?/, '') || fallback;
}

interface LiveVoiceProps {
  session: string | null;
  controlsHost: HTMLElement;
  onLabel: (label?: string) => void;
  after: string | undefined;
  transcriptReady: boolean;
  onSignal: (voice: VoiceSignal | null) => void;
}

const History = createContext<VoiceTranscriptStore | null>(null);

export function VoiceHistory({children}: {children: ReactNode}) {
  const [history] = useState(createVoiceTranscriptStore);
  return <History value={history}>{children}</History>;
}
export function useVoiceHistory(session: string | null) {
  const history = useContext(History)!;
  const snapshot = useCallback(() => history.getSnapshot(session), [history, session]);
  return useSyncExternalStore(history.subscribe, snapshot);
}

export function LiveVoice({session, ...props}: LiveVoiceProps) {
  return session === null ? null : <SessionVoice key={session} session={session} {...props} />;
}

function SessionVoice({session, controlsHost, after, transcriptReady, onSignal, onLabel}: LiveVoiceProps & {session: string}) {
  const {Elapsed} = useSlots();
  const onTranscript = useContext(History)!.update;
  const glow = useGlowSettings()?.glow;
  const [available, setAvailable] = useState(false);
  const [interaction, setInteraction] = useState<'idle' | 'connecting' | 'active' | 'stopping'>('idle');
  const [status, setStatus] = useState<VoiceStatus | null>(null);
  const [muteRequest, setMuteRequest] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const active = useRef<Capture | null>(null);
  const availabilityRead = useRef(0);

  const refreshAvailable = useCallback(() => {
    const read = ++availabilityRead.current;
    void client().voiceAvailable(session).then(
      supported => { if (read === availabilityRead.current) setAvailable(supported); },
      () => { if (read === availabilityRead.current) setAvailable(false); },
    );
  }, [session]);

  useEffect(() => {
    refreshAvailable();
    window.addEventListener('focus', refreshAvailable);
    return () => {
      window.removeEventListener('focus', refreshAvailable);
      ++availabilityRead.current;
    };
  }, [refreshAvailable]);

  const publish = useCallback((capture: Capture, update: VoiceStatus | null | undefined, ended: boolean) => {
    const turns = update?.turns;
    if (!capture.reported && !update?.started && !turns?.length) return;
    if (capture.reported && !ended && !turns?.length) return;
    capture.reported = true;
    onTranscript(session, {token: capture.token, after: capture.after, turns: turns ?? [], ended});
  }, [session, onTranscript]);

  const close = useCallback(async (capture: Capture) => {
    capture.stopping = true;
    capture.peer?.close();
    onSignal(null);
    clearTimeout(capture.timer);
    let update: VoiceStatus | null | undefined;
    try {
      update = await client().voiceStop(session, capture.token);
    } finally {
      await capture.reading;
      publish(capture, update, true);
    }
    return update?.error ?? null;
  }, [session, publish, onSignal]);

  useLayoutEffect(() => () => {
    const capture = active.current;
    active.current = null;
    if (capture && !capture.stopping) void close(capture).catch(() => {});
  }, [close]);

  function finish(capture: Capture, problem: string | null) {
    if (active.current !== capture) return;
    clearTimeout(capture.timer);
    capture.peer?.close();
    onSignal(null);
    active.current = null;
    setInteraction('idle');
    setStatus(null);
    setMuteRequest(false);
    setError(problem);
    refreshAvailable();
  }

  async function end(capture: Capture, problem: string | null = null) {
    if (active.current !== capture || capture.stopping) return;
    const closing = close(capture);
    setInteraction('stopping');
    setStatus(null);
    setError(null);
    try {
      finish(capture, await closing ?? problem);
    } catch (error) {
      finish(capture, message(error, problem ?? 'Could not stop live voice.'));
    }
  }

  function read(capture: Capture) {
    const muteRevision = capture.muteRevision;
    capture.reading = client().voiceStatus(session, capture.token).then(update => {
      const ended = !update || update.phase === 'ended';
      publish(capture, update, ended && !capture.stopping);
      if (active.current !== capture || capture.stopping) return;
      if (ended) {
        finish(capture, update?.error ?? null);
        return;
      }
      if (capture.peer) {
        const peer = capture.peer;
        if (update.sdpAnswer) {
          void peer.connect(update.sdpAnswer).then(() => {
            if (active.current === capture && !capture.stopping) onSignal(peer);
          }, error => void end(capture, message(error, 'Could not connect live audio.')));
        }
        if (muteRevision === capture.muteRevision && !capture.muting && !update.mutePending) {
          if (update.error && !update.muted) {
            void end(capture, update.error);
            return;
          }
          peer.setMuted(update.muted);
        }
      }
      setStatus(capture.peer ? {...update, ...capture.peer.levels()} : update);
      setInteraction('active');
      capture.timer = window.setTimeout(() => read(capture), 250);
    }).catch(error => {
      if (active.current === capture && !capture.stopping) {
        void end(capture, message(error, 'Could not read live voice updates.'));
      }
    });
  }

  async function start() {
    if (!available || !transcriptReady || active.current) return;
    const capture: Capture = {
      token: crypto.randomUUID().replaceAll('-', ''), after, reported: false, stopping: false, muting: false,
      startedAt: performance.now(),
      muteRevision: 0,
    };
    active.current = capture;
    setInteraction('connecting');
    setError(null);
    try {
      if (location.protocol === 'https:' || (glow?.enabled && glow.voice)) {
        capture.peer = new VoicePeer(problem => void end(capture, problem));
        const offer = await capture.peer.offer();
        if (active.current !== capture || capture.stopping) return;
        await client().voiceStart(session, capture.token, offer);
      } else {
        await client().voiceStart(session, capture.token);
      }
      if (active.current === capture && !capture.stopping) read(capture);
    } catch (error) {
      finish(capture, message(error, 'Could not start live voice.'));
    }
  }

  async function toggleMute() {
    const capture = active.current;
    if (!capture || capture.stopping || capture.muting || status?.voice == null || status.mutePending) return;
    capture.muting = true;
    setMuteRequest(true);
    setError(null);
    try {
      if (!status.muted) capture.peer?.setMuted(true);
      capture.muteRevision++;
      await client().voiceMute(session, capture.token, !status.muted);
    } catch (error) {
      const problem = message(error, 'Could not change live voice mute.');
      if (capture.peer && !status.muted) void end(capture, problem);
      else if (active.current === capture && !capture.stopping) setError(problem);
    } finally {
      capture.muting = false;
      if (active.current === capture) setMuteRequest(false);
    }
  }

  const phase = interaction === 'idle' ? 'ended' : status?.phase ?? (interaction === 'stopping' ? 'stopping' : 'connecting');
  const problem = error ?? status?.error;
  const label = phase === 'ended' ? undefined : labels[phase];
  useLayoutEffect(() => {
    onLabel(label);
    return () => onLabel(undefined);
  }, [label, onLabel]);
  const muteLabel = status?.muted ? 'Unmute' : 'Mute';
  const controls = phase === 'ended'
    ? available && <Button label="Live voice" tooltip="Live voice" isIconOnly variant="ghost" size="sm"
        icon={<ComposerIcon name="microphone" />} isDisabled={!transcriptReady} onClick={() => void start()} />
    : <HStack gap={3} vAlign="center" className="live-voice">
        <VisuallyHidden role="status">{label}</VisuallyHidden>
        {status?.voice != null && phase !== 'stopping' && <>
          <VisuallyHidden>
            <meter aria-label="Microphone level" min={0} max={1} value={status.input} />
            <meter aria-label="Speaker level" min={0} max={1} value={status.output} />
          </VisuallyHidden>
          <Button label={muteLabel} tooltip={muteLabel} variant="ghost" size="sm" isIconOnly
            className={status.muted ? 'voice-muted' : 'voice-active'} icon={<ComposerIcon name="microphone" />}
            isDisabled={muteRequest || status.mutePending} onClick={() => void toggleMute()} />
        </>}
        {active.current && <Elapsed startedAt={active.current.startedAt} />}
        <Button label="End live voice" tooltip="End live voice" variant="secondary" size="sm" isIconOnly
          className="composer-stop" icon={<ComposerIcon name="stop" />} isDisabled={phase === 'stopping'}
          onClick={() => { if (active.current) void end(active.current); }} />
      </HStack>;
  return <>
    {createPortal(controls, controlsHost)}
    {problem && <Text role="alert" type="supporting">{problem}</Text>}
  </>;
}
