import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {UnavailableTileProps} from './api';

export function UnavailableTile({id, missing, status, last, retry, manage, remove}: UnavailableTileProps) {
  const loading = status === 'loading';
  return <VStack className="tile-placeholder" align="center" justify="center" gap={3} padding={3} style={{overflowWrap: 'anywhere'}}>
    <Text role="status">{loading ? 'Loading user tiles…'
      : status === 'error' ? 'Could not load user tiles for this profile.'
      : missing ? `Script missing for “${missing.title}”.`
      : `The tile definition “${id}” is not available in this profile.`}</Text>
    {missing && <Text>Restore <code style={{whiteSpace: 'pre-wrap'}}>{missing.scriptPath}</code> in this profile, then choose Reload tile catalog.</Text>}
    {!loading && <HStack wrap="wrap" justify="center" gap={2}>
      <Button label={status === 'error' ? 'Retry loading user tiles' : 'Reload tile catalog'} size="sm" onClick={retry} />
      <Button label="Manage tiles" size="sm" onClick={manage} />
      {remove && <Button label={last ? 'Replace with Chat' : 'Remove tile'} size="sm" onClick={remove} />}
    </HStack>}
  </VStack>;
}
