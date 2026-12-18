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

function diffPath(file: ProjectDiffFile) {
  return file.previousPath ? `Renamed: ${file.previousPath} → ${file.path}` : file.path;
}

function ChangedFiles({files, untracked}: {files?: ProjectDiffFile[]; untracked?: string[]}) {
  let added = 0, removed = 0;
  if (files) for (const file of files) {
    added += file.added ?? 0;
    removed += file.removed ?? 0;
  }
  return <VStack gap={2} padding={3} className="mobile-changes">
    {files && <HStack hAlign="end"><ChangeCounts added={added} removed={removed} /></HStack>}
    {files ? files.map(file => <HStack key={file.path} hAlign="between" vAlign="center" gap={2}>
      <Text type="code" wordBreak="break-word">{diffPath(file)}</Text>
      {file.added === null || file.removed === null ? <Text type="supporting">Binary file</Text>
        : <ChangeCounts added={file.added} removed={file.removed} />}
    </HStack>) : untracked?.map(path => <Text key={path} type="code" wordBreak="break-word">{path}</Text>)}
  </VStack>;
}

export interface DiffPanelProps {
  session: string;
  project: string;
  mobile?: boolean;
}

export function DiffPanel({session, project, mobile}: DiffPanelProps) {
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
            {count > 0 && (mobile
              ? <ChangedFiles files={group?.files} untracked={group ? undefined : result.untracked} />
              : <ul style={{margin: 0, paddingInlineStart: '1.5em'}}>
                {group ? group.files.map(file => <li key={file.path}>
                  <Text>{diffPath(file)}</Text>{' '}
                  <Text type="supporting" color="secondary">
                    {file.added === null ? 'Binary file' : `+${file.added}/−${file.removed}`}
                  </Text>
                </li>) : result.untracked.map(path => <li key={path}><Text>{path}</Text></li>)}
              </ul>)}
            {group?.patch && <CodeBlock code={group.patch} isDiff className="project-patch" />}
          </VStack>;
        })}
      </VStack>}
  </VStack>;
}
