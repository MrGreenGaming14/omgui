import {useEffect, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {ProjectDiff} from '../shared/projectDiff';

export function DiffPanel({session, project}: {session: string; project: string}) {
  const [attempt, setAttempt] = useState(0);
  const [result, setResult] = useState<ProjectDiff | {status: 'error'; message: string}>();

  useEffect(() => {
    let cancelled = false;
    setResult(undefined);
    void window.omgui.projectDiff(session).then(diff => {
      if (!cancelled) setResult(diff);
    }, error => {
      if (!cancelled) setResult({status: 'error', message: error instanceof Error ? error.message : String(error)});
    });
    return () => { cancelled = true; };
  }, [session, project, attempt]);

  return <VStack as="section" aria-label="Project diff" width="100%" minHeight={0} isScrollable padding={3} gap={3}
    style={{minWidth: 0, overflowWrap: 'anywhere'}}>
    <HStack gap={2} wrap="wrap">
      <Text color="secondary">{project}</Text>
      <Button label="Refresh diff" size="sm" variant="ghost" isDisabled={!result} onClick={() => setAttempt(n => n + 1)} />
    </HStack>
    {!result ? <Text as="p" color="secondary" role="status">Loading diff…</Text>
      : result.status === 'error' ? <VStack role="alert" style={{color: 'var(--color-error)'}}>
        <Text color="inherit">Could not load the diff. {result.message}</Text>
      </VStack>
      : result.status === 'not-repository' ? <Text as="p" color="secondary">This project is not a Git repository.</Text>
      : result.status === 'clean' ? <Text as="p" color="secondary">Working tree is clean.</Text>
      : result.status === 'changed' && <>
        <ul aria-label="Changed files" style={{margin: 0, paddingInlineStart: '1.5em'}}>
          {result.files.map(file => <li key={file.path}>
            <Text>{file.path}</Text>{' '}
            <Text type="supporting" color="secondary">
              {'untracked' in file ? 'Untracked' : file.added === null ? 'Binary file' : `+${file.added}/−${file.removed}`}
            </Text>
          </li>)}
        </ul>
        {result.patch && <pre aria-label="Git patch" tabIndex={0}
          style={{margin: 0, minWidth: 0, overflowX: 'auto', fontSize: '0.85em'}}>{result.patch}</pre>}
      </>}
  </VStack>;
}
