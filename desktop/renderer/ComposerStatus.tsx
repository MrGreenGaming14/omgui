import {useEffect, useState} from 'react';
import {HStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Text} from '@astryxdesign/core/Text';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';
import type {Transcript} from '../shared/api';

const labels = {
  starting: 'Starting session…',
  working: 'Working…',
  waiting: 'Waiting for your decision…',
  interrupting: 'Interrupting…',
};

function Elapsed({startedAt}: {startedAt: number}) {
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

export function ComposerStatus({phase, transcript, startedAt, canInterrupt}: {
  phase?: keyof typeof labels;
  transcript?: Transcript;
  startedAt?: number;
  canInterrupt: boolean;
}) {
  const activity = phase === 'working' ? transcript?.composerActivity : undefined;
  const label = activity?.kind === 'thinking' ? 'Thinking…'
    : activity?.kind === 'tool' ? activity.detail ? `Running tool: ${activity.detail}` : 'Running a tool…'
    : activity?.kind === 'retry' ? activity.detail ? `Retrying… ${activity.detail}` : 'Retrying…'
    : phase && labels[phase];
  return (
    <>
      <VisuallyHidden role="status">{label}</VisuallyHidden>
      {phase && (
        <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap" className="composer-status" data-phase={phase} data-activity={activity?.kind}>
          <HStack gap={2} vAlign="center" wrap="wrap" className="composer-status-primary">
            {phase !== 'waiting' && <Spinner size="sm" aria-hidden="true" />}
            <Text type="supporting" weight="semibold" className={phase === 'working' ? 'composer-working-label' : undefined}
              color={phase === 'waiting' ? 'secondary' : 'primary'} wordBreak="break-word" aria-hidden="true">
              {label}
            </Text>
            {startedAt !== undefined && <Elapsed key={startedAt} startedAt={startedAt} />}
          </HStack>
          {canInterrupt && <Text type="supporting" color="secondary" className="composer-interrupt-hint">esc to interrupt</Text>}
        </HStack>
      )}
    </>
  );
}
