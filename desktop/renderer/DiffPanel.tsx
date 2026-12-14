import {useEffect, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {CodeBlock} from '@astryxdesign/core/CodeBlock';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {ProjectDiff, ProjectDiffFile} from '../shared/projectDiff';

function ChangeCounts({added, removed}: {added: number; removed: number}) {
  return <HStack gap={2}>
    <Text type="supporting" className="mobile-added" hasTabularNumbers>+{added}</Text>
    <Text type="supporting" className="mobile-removed" hasTabularNumbers>−{removed}</Text>
  </HStack>;
}

function ChangedFiles({files}: {files: ProjectDiffFile[]}) {
  let added = 0, removed = 0;
  for (const file of files) if (!('untracked' in file)) {
    added += file.added ?? 0;
    removed += file.removed ?? 0;
  }
  return <VStack gap={2} padding={3} className="mobile-changes" aria-label="Changed files">
    <HStack hAlign="between" vAlign="center" gap={2}>
      <Text weight="semibold">{files.length} {files.length === 1 ? 'file' : 'files'} changed</Text>
      <ChangeCounts added={added} removed={removed} />
    </HStack>
    {files.map(file => <HStack key={file.path} hAlign="between" vAlign="center" gap={2}>
      <Text type="code" wordBreak="break-word">{file.path}</Text>
      {'untracked' in file ? <Text type="supporting">Untracked</Text>
        : file.added === null || file.removed === null ? <Text type="supporting">Binary</Text>
        : <ChangeCounts added={file.added} removed={file.removed} />}
    </HStack>)}
  </VStack>;
}

export function DiffPanel({session, project, mobile}: {session: string; project: string; mobile?: boolean}) {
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
        {mobile ? <ChangedFiles files={result.files} /> : <ul aria-label="Changed files" style={{margin: 0, paddingInlineStart: '1.5em'}}>
          {result.files.map(file => <li key={file.path}>
            <Text>{file.path}</Text>{' '}
            <Text type="supporting" color="secondary">
              {'untracked' in file ? 'Untracked' : file.added === null ? 'Binary file' : `+${file.added}/−${file.removed}`}
            </Text>
          </li>)}
        </ul>}
        {result.patch && <CodeBlock code={result.patch} isDiff className="project-patch" />}
      </>}
  </VStack>;
}
