import {useCallback, useEffect, useLayoutEffect, useRef, useState} from 'react';
import {createPortal} from 'react-dom';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {VoicePhase, VoiceStatus} from '../shared/voice';
import './liveVoice.css';

const labels: Record<Exclude<VoicePhase, 'ended'>, string> = {
  connecting: 'Connecting live voice…',
  listening: 'Live voice is listening',
  working: 'Live voice is working',
  speaking: 'Live voice is speaking',
  muted: 'Live voice is muted',
  error: 'Live voice has a problem',
  stopping: 'Ending live voice…',
};

interface Capture {
  token: string;
  stopping: boolean;
  muting: boolean;
  timer?: number;
}

function message(error: unknown, fallback: string): string {
  if (!(error instanceof Error)) return fallback;
  return error.message.replace(/^Error invoking remote method '[^']+': (?:Error: )?/, '') || fallback;
}

/** The keyed child ends its capture before controls for another session can start one. */
export function LiveVoice({session, idleHost}: {session: string | null; idleHost?: HTMLElement}) {
  return session === null ? null : <SessionVoice key={session} session={session} idleHost={idleHost} />;
}

function SessionVoice({session, idleHost}: {session: string; idleHost?: HTMLElement}) {
  const [available, setAvailable] = useState(false);
  const [interaction, setInteraction] = useState<'idle' | 'connecting' | 'active' | 'stopping'>('idle');
  const [status, setStatus] = useState<VoiceStatus | null>(null);
  const [muteRequest, setMuteRequest] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const active = useRef<Capture | null>(null);
  const availabilityRead = useRef(0);

  const refreshAvailable = useCallback(() => {
    const read = ++availabilityRead.current;
    void window.omgui.voiceAvailable(session).then(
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

  useLayoutEffect(() => () => {
    const capture = active.current;
    active.current = null;
    if (!capture) return;
    clearTimeout(capture.timer);
    if (!capture.stopping) void window.omgui.voiceStop(session, capture.token).catch(() => {});
  }, [session]);

  function finish(capture: Capture, problem: string | null) {
    if (active.current !== capture) return;
    clearTimeout(capture.timer);
    active.current = null;
    setInteraction('idle');
    setStatus(null);
    setMuteRequest(false);
    setError(problem);
    refreshAvailable();
  }

  async function end(capture: Capture, problem: string | null = null) {
    if (active.current !== capture || capture.stopping) return;
    capture.stopping = true;
    clearTimeout(capture.timer);
    setInteraction('stopping');
    setStatus(null);
    setError(null);
    try {
      await window.omgui.voiceStop(session, capture.token);
      finish(capture, problem);
    } catch (error) {
      finish(capture, message(error, problem ?? 'Could not stop live voice.'));
    }
  }

  async function read(capture: Capture) {
    try {
      const update = await window.omgui.voiceStatus(session, capture.token);
      if (active.current !== capture || capture.stopping) return;
      if (!update || update.phase === 'ended') {
        finish(capture, update?.error ?? null);
        return;
      }
      setStatus(update);
      setInteraction('active');
      capture.timer = window.setTimeout(() => void read(capture), 250);
    } catch (error) {
      if (active.current === capture && !capture.stopping) {
        void end(capture, message(error, 'Could not read live voice updates.'));
      }
    }
  }

  async function start() {
    if (!available || active.current) return;
    const capture: Capture = {token: crypto.randomUUID().replaceAll('-', ''), stopping: false, muting: false};
    active.current = capture;
    setInteraction('connecting');
    setError(null);
    try {
      // Invoke synchronously from the button click, before yielding user activation.
      await window.omgui.voiceStart(session, capture.token);
      if (active.current === capture && !capture.stopping) void read(capture);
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
      await window.omgui.voiceMute(session, capture.token, !status.muted);
    } catch (error) {
      if (active.current === capture && !capture.stopping) setError(message(error, 'Could not change live voice mute.'));
    } finally {
      capture.muting = false;
      if (active.current === capture) setMuteRequest(false);
    }
  }

  const phase = interaction === 'idle' ? 'ended' : status?.phase ?? (interaction === 'stopping' ? 'stopping' : 'connecting');
  const problem = error ?? status?.error;
  const idleTrigger = phase === 'ended' && available
    ? <Button label="Live voice" variant="ghost" size="sm" icon={<Icon icon="microphone" size="sm" />} onClick={() => void start()} />
    : null;
  const showPanel = phase !== 'ended' || Boolean(problem) || Boolean(status?.turns.length);
  if (!idleTrigger && !showPanel) return null;
  return (
    <>
      {idleTrigger && (idleHost ? createPortal(idleTrigger, idleHost) : <HStack>{idleTrigger}</HStack>)}
      {showPanel && (
        <VStack className="live-voice" gap={2}>
          {phase !== 'ended' && (
            <HStack gap={2} vAlign="center" wrap="wrap">
              <Text type="supporting" color="secondary" role="status">{labels[phase]}</Text>
              {status?.voice != null && phase !== 'stopping' && (
                <>
                  <meter aria-label="Microphone level" min={0} max={1} value={status.input} />
                  <meter aria-label="Speaker level" min={0} max={1} value={status.output} />
                  <Button label={status.muted ? 'Unmute' : 'Mute'} variant="secondary" size="sm"
                    isDisabled={muteRequest || status.mutePending} onClick={() => void toggleMute()} />
                </>
              )}
              <Button label="End live voice" variant="secondary" size="sm" isDisabled={phase === 'stopping'}
                onClick={() => { if (active.current) void end(active.current); }} />
            </HStack>
          )}
          {problem && <Text role="alert" type="supporting">{problem}</Text>}
          {Boolean(status?.turns.length) && (
            <VStack as="ol" gap={1} className="live-voice-turns" aria-label="Live voice transcript">
              {status?.turns.map(line => (
                <VStack as="li" key={`${line.turn}:${line.role}`}>
                  <Text type="supporting" color={line.isFinal ? 'primary' : 'secondary'}>
                    <Text type="inherit" weight="semibold">{line.role === 'user' ? 'You: ' : 'Assistant: '}</Text>{line.text}
                  </Text>
                </VStack>
              ))}
            </VStack>
          )}
        </VStack>
      )}
    </>
  );
}
