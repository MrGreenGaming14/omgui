import {useEffect, useState} from 'react';
import {HStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Text} from '@astryxdesign/core/Text';
import {Tooltip} from '@astryxdesign/core/Tooltip';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';
import type {Transcript} from '../shared/api';
import {useReducedMotion} from './motion';
import type {TranscriptStore} from './transcriptModel';

const labels = {
  starting: 'Starting session…',
  working: 'Working…',
  waiting: 'Waiting for your decision…',
  interrupting: 'Interrupting…',
};

const workingWords = ['Working…', 'Thinking…', 'Considering…', 'Exploring…'] as const;
const workingWordMs = 1600;

function useRotatingWord(enabled: boolean) {
  const [index, setIndex] = useState(0);
  useEffect(() => {
    if (!enabled) return;
    const timer = window.setInterval(() => setIndex(i => (i + 1) % workingWords.length), workingWordMs);
    return () => window.clearInterval(timer);
  }, [enabled]);
  return enabled ? workingWords[index] : labels.working;
}

function OutputRate({store}: {store: TranscriptStore}) {
  const [rate, setRate] = useState(store.getOutputRate);
  useEffect(() => {
    const timer = window.setInterval(() => setRate(store.getOutputRate()), 500);
    return () => window.clearInterval(timer);
  }, [store]);

  if (rate === undefined) return null;
  return <Tooltip content="Estimated output tokens per second from streamed text" hasHoverIndication={false}>
    <Text type="supporting" color="secondary" hasTabularNumbers textWrap="nowrap">≈{rate.toFixed(1)} tok/s</Text>
  </Tooltip>;
}

export function WorkingIndicator({store, stream}: {store: TranscriptStore; stream?: string}) {
  return <HStack gap={2} vAlign="center" className="composer-activity">
    <Spinner size="md" aria-label="Working" />
    {stream !== undefined && <OutputRate key={stream} store={store} />}
  </HStack>;
}

export function Elapsed({startedAt}: {startedAt: number}) {
  const [seconds, setSeconds] = useState(() => Math.floor((performance.now() - startedAt) / 1000));
  useEffect(() => {
    let timer: number;
    function tick() {
      const age = performance.now() - startedAt;
      setSeconds(Math.floor(age / 1000));
      timer = window.setTimeout(tick, 1000 - age % 1000);
    }
    timer = window.setTimeout(tick, 1000 - (performance.now() - startedAt) % 1000);
    return () => window.clearTimeout(timer);
  }, [startedAt]);

  const minutes = Math.floor(seconds / 60);
  const elapsed = minutes === 0 ? `${seconds}s`
    : minutes < 60 ? `${minutes}m ${String(seconds % 60).padStart(2, '0')}s`
    : `${Math.floor(minutes / 60)}h ${String(minutes % 60).padStart(2, '0')}m`;
  return <Text type="supporting" color="secondary" className="composer-elapsed" hasTabularNumbers>{elapsed}</Text>;
}

export function ComposerStatus({phase, transcript, canInterrupt, rotateWords}: {
  phase?: keyof typeof labels;
  transcript?: Transcript;
  canInterrupt: boolean;
  rotateWords?: boolean;
}) {
  const activity = phase === 'working' ? transcript?.composerActivity : undefined;
  // Rotating words replace tool/think detail while working; explicit retries
  // keep their label. The aria status stays a stable "Working…" so screen
  // readers are not spammed by word changes.
  const rotating = rotateWords === true && phase === 'working' && activity?.kind !== 'retry';
  const reduceMotion = useReducedMotion(rotating);
  const word = useRotatingWord(rotating && !reduceMotion);
  const label = rotating ? word
    : activity?.kind === 'thinking' ? 'Thinking…'
    : activity?.kind === 'tool' ? activity.detail ? `Running tool: ${activity.detail}` : 'Running a tool…'
    : activity?.kind === 'retry' ? activity.detail ? `Retrying… ${activity.detail}` : 'Retrying…'
    : phase && labels[phase];
  return (
    <>
      <VisuallyHidden role="status">{rotating ? labels.working : label}</VisuallyHidden>
      {phase && (
        <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap" className="composer-status" data-phase={phase} data-activity={activity?.kind}>
          <HStack gap={2} vAlign="center" wrap="wrap" className="composer-status-primary">
            {phase !== 'waiting' && phase !== 'working' && <Spinner size="sm" aria-hidden="true" />}
            <Text type="supporting" weight="semibold" className={phase === 'working' ? 'composer-working-label' : undefined}
              color={phase === 'waiting' ? 'secondary' : 'primary'} wordBreak="break-word" aria-hidden="true">
              {label}
            </Text>
          </HStack>
          {canInterrupt && <Text type="supporting" color="secondary" className="composer-interrupt-hint">esc to interrupt</Text>}
        </HStack>
      )}
    </>
  );
}
