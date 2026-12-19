import {client} from './client';
import {useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {FullOutputRef} from '../../../app/shared/api';

const unavailable = 'Full output is unavailable. If you rerun the command, redirect its output to a file.';

type CopyStatus = 'copying' | 'copied' | 'unavailable' | 'failed';

function CopyFullOutput({sessionId, callId}: {sessionId: string; callId: string}) {
  const [status, setStatus] = useState<CopyStatus>();
  const copy = async () => {
    setStatus('copying');
    try {
      const result = await client().copyFullOutput(sessionId, callId);
      setStatus(result.status);
    } catch {
      setStatus('failed');
    }
  };
  return <HStack gap={2} wrap="wrap" vAlign="center">
    <Button size="sm" variant="secondary" label="Copy full output" isDisabled={status === 'copying'} onClick={copy} />
    <Text type="supporting" color="secondary" role="status">
      {status === 'copying' ? 'Copying full output…'
        : status === 'copied' ? 'Full output copied.'
        : status === 'unavailable' ? unavailable
        : status === 'failed' ? 'Could not copy full output. Try again.'
        : null}
    </Text>
  </HStack>;
}

export function FullOutputAction({sessionId, output}: {sessionId?: string; output?: FullOutputRef}) {
  if (!sessionId || !output) return null;
  return 'callId' in output
    ? <CopyFullOutput key={JSON.stringify([sessionId, output.callId])} sessionId={sessionId} callId={output.callId} />
    : <Text type="supporting" color="secondary">{unavailable}</Text>;
}
