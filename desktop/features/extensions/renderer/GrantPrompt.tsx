import {Button} from '@astryxdesign/core/Button';
import {VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {GrantPromptProps} from './api';

export function GrantPrompt({state: {manifest, granted, approved}, onGrant, onRevoke, busy}: GrantPromptProps) {
  const missing = manifest.permissions.filter(cap => !granted.includes(cap));
  const revocable = approved && manifest.trust !== 'bundled' && manifest.permissions.some(cap =>
    cap !== 'ui' && !(manifest.trust === 'imported' && cap === 'storage.extension'));
  return <VStack gap={2} hAlign="start">
    <Text type="supporting">Allowed: {granted.join(', ')}</Text>
    {missing.length > 0 && <>
      <Text type="supporting">Requested: {missing.join(', ')}</Text>
      <Button size="sm" label="Review permissions" isDisabled={busy} onClick={onGrant} />
    </>}
    {revocable && <Button size="sm" label={manifest.trust === 'local' ? 'Revoke and disable' : 'Revoke permissions'}
      isDisabled={busy} onClick={onRevoke} />}
  </VStack>;
}
