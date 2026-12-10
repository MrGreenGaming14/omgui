import {useEffect, useState} from 'react';
import {HStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Text} from '@astryxdesign/core/Text';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';

const labels = {
  starting: 'Starting session…',
  sending: 'Sending…',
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

export function ComposerStatus({phase, startedAt, canInterrupt}: {
  phase?: keyof typeof labels;
  startedAt?: number;
  canInterrupt: boolean;
}) {
  return (
    <>
      <VisuallyHidden role="status">{phase && labels[phase]}</VisuallyHidden>
      {phase && (
        <HStack gap={2} vAlign="center" wrap="wrap" className="composer-status" data-phase={phase}>
          {phase !== 'waiting' && <Spinner size="sm" aria-hidden="true" />}
          <Text type="supporting" weight="semibold" className={phase === 'working' ? 'composer-working-label' : undefined}
            color={phase === 'waiting' ? 'secondary' : 'primary'} aria-hidden="true">
            {labels[phase]}
          </Text>
          {startedAt !== undefined && <Elapsed key={startedAt} startedAt={startedAt} />}
          {canInterrupt && <Text type="supporting" color="secondary" className="composer-interrupt-hint">
            <Text type="supporting" aria-hidden="true">· </Text>esc to interrupt
          </Text>}
        </HStack>
      )}
    </>
  );
}
