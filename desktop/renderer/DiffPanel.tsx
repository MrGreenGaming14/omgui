import {useEffect, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {CodeBlock} from '@astryxdesign/core/CodeBlock';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {ProjectDiff} from '../shared/projectDiff';

export function DiffPanel({session, project}: {session: string; project: string}) {
  const [attempt, setAttempt] = useState(0);
  const [result, setResult] = useState<ProjectDiff | {status: 'error'; message: string}>();

  useEffect(() => {
    let cancelled = false;
    setResult(undefined);
    void window.omgui.projectDiff(session, project).then(diff => {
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
      : result.status === 'changed' && <VStack as="section" aria-label="Changed files" gap={3}>
        {(['staged', 'unstaged', 'untracked'] as const).map(key => {
          const label = {staged: 'Staged', unstaged: 'Unstaged', untracked: 'Untracked'}[key];
          const group = key === 'untracked' ? undefined : result[key];
          const count = group ? group.files.length : result.untracked.length;
          return <VStack as="section" key={key} aria-label={label} gap={2}>
            <Text as="h3" type="label">{label} ({count})</Text>
            {count > 0 && <ul style={{margin: 0, paddingInlineStart: '1.5em'}}>
              {group ? group.files.map(file => <li key={file.path}>
                <Text>{file.previousPath ? `Renamed: ${file.previousPath} → ${file.path}` : file.path}</Text>{' '}
                <Text type="supporting" color="secondary">
                  {file.added === null ? 'Binary file' : `+${file.added}/−${file.removed}`}
                </Text>
              </li>) : result.untracked.map(path => <li key={path}><Text>{path}</Text></li>)}
            </ul>}
            {group?.patch && <CodeBlock code={group.patch} isDiff className="project-patch" />}
          </VStack>;
        })}
      </VStack>}
  </VStack>;
}
