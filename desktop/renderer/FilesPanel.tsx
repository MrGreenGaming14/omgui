import {useEffect, useState, type CSSProperties, type ReactNode} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {ProjectDirectoryResult, ProjectFileResult} from '../shared/projectFiles';

const rootPath: string[] = [];
const unavailable = 'Project folder is unavailable.';
const listStyle: CSSProperties = {margin: 0, listStyle: 'none'};
const nestedListStyle: CSSProperties = {
  ...listStyle, marginInlineStart: 'var(--spacing-2)', borderInlineStart: 'thin solid var(--color-border)',
};
// Each wrapper may shrink below its longest name, so a row ends in an ellipsis instead of widening the panel.
const fillStyle: CSSProperties = {minInlineSize: 0};
const nameButtonStyle: CSSProperties = {maxInlineSize: '100%'};
const previewStyle: CSSProperties = {
  whiteSpace: 'pre-wrap', overflowWrap: 'anywhere', overflow: 'auto', maxBlockSize: '40vh', margin: 0,
  padding: 'var(--spacing-2)', border: 'thin solid var(--color-border)', borderRadius: 'var(--radius-element)',
};

type Browse = {
  session: string;
  project: string;
  onOpen: (segments: string[]) => void;
};

function FileMessage({children, error = false}: {children: ReactNode; error?: boolean}) {
  return <Text as="p" type="supporting" color={error ? 'inherit' : 'secondary'} role={error ? 'alert' : 'status'}
    style={error ? {color: 'var(--color-text-error)'} : undefined}>{children}</Text>;
}

function Folder({name, parent, ...browse}: Browse & {name: string; parent: string[]}) {
  const [path, setPath] = useState<string[]>();
  return <>
    <Button label={name} aria-label={name} size="sm" variant="ghost" aria-expanded={!!path}
      style={nameButtonStyle} icon={<Text aria-hidden="true" color="inherit">{path ? '▾' : '▸'}</Text>}
      onClick={() => setPath(current => current ? undefined : [...parent, name])}>
      <Text dir="auto" color="inherit" maxLines={1}>{name}</Text>
    </Button>
    {path && <Directory {...browse} path={path} />}
  </>;
}

function Directory({session, project, path, onOpen}: Browse & {path: string[]}) {
  const [listing, setListing] = useState<ProjectDirectoryResult>();
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let current = true;
    void window.omgui.listProjectFiles(session, path, project).then(result => {
      if (current) setListing(result);
    }, () => {
      if (current) setListing({status: path.length ? 'inaccessible' : 'unavailable'});
    });
    return () => { current = false; };
  }, [session, project, path, attempt]);

  if (!listing) return <FileMessage>Loading files…</FileMessage>;
  if (listing.status !== 'directory') return <>
    <FileMessage error>{listing.status === 'unavailable' ? unavailable : 'Could not list this folder.'}</FileMessage>
    <Button label="Retry listing files" size="sm" variant="ghost" onClick={() => {
      setListing(undefined);
      setAttempt(n => n + 1);
    }} />
  </>;

  return <>
    {listing.entries.length > 0 ? <VStack as="ul" role="list" aria-label={path.at(-1) ?? 'Project folder'}
      paddingInlineStart={path.length ? 2 : 0} style={path.length ? nestedListStyle : listStyle}>
      {listing.entries.map(({name, kind}) => <FileRow key={name} name={name} directory={kind === 'directory'}
        parent={path} session={session} project={project} onOpen={onOpen} />)}
    </VStack> : !listing.truncated && <FileMessage>No browsable entries.</FileMessage>}
    {listing.truncated && <FileMessage>This folder has more entries than can be shown.</FileMessage>}
  </>;
}

function FileRow({name, directory, parent, session, project, onOpen}: Browse & {name: string; directory: boolean; parent: string[]}) {
  return <li>{directory
    ? <Folder name={name} parent={parent} session={session} project={project} onOpen={onOpen} />
    : <Button label={name} aria-label={name} size="sm" variant="ghost" style={nameButtonStyle}
      onClick={() => onOpen([...parent, name])}>
      <Text dir="auto" color="inherit" maxLines={1}>{name}</Text>
    </Button>}
  </li>;
}

export function ProjectFilePreview({session, path, project}: {session: string; path: string[]; project?: string}) {
  const [result, setResult] = useState<ProjectFileResult>();
  useEffect(() => {
    let current = true;
    void window.omgui.readProjectFile(session, path, project).then(file => {
      if (current) setResult(file);
    }, () => {
      if (current) setResult({status: 'inaccessible'});
    });
    return () => { current = false; };
  }, [session, path, project]);

  const status = result?.status;
  return <VStack as="section" aria-label="File preview" gap={1} paddingBlockStart={1}
    style={{minInlineSize: 0, overflowWrap: 'anywhere', borderBlockStart: 'thin solid var(--color-border)'}}>
    <Text as="p" type="supporting" color="secondary">{path.join('/')}</Text>
    {result?.status === 'text' ? <pre tabIndex={0} style={previewStyle}>{result.text}</pre>
      : status === 'unavailable' ? <FileMessage error>{unavailable}</FileMessage>
      : status === 'inaccessible' ? <FileMessage error>Could not read this file.</FileMessage>
      : status === 'binary' ? <FileMessage>This file is not UTF-8 text.</FileMessage>
      : status === 'tooLarge' ? <FileMessage>This file is too large to preview.</FileMessage>
      : <FileMessage>Loading file…</FileMessage>}
  </VStack>;
}

export function FilesPanel({session, project}: {session: string; project: string}) {
  const [selection, setSelection] = useState<{path: string[]; version: number}>();
  return <VStack as="section" aria-label="Project files" width="100%" minHeight={0} isScrollable padding={3} gap={2}
    style={fillStyle}>
    <Text as="p" type="supporting" color="secondary" wordBreak="break-all">Files for {project}</Text>
    <VStack isScrollable minHeight={0} style={selection ? {...fillStyle, maxBlockSize: '45%'} : fillStyle}>
      <Directory session={session} project={project} path={rootPath}
        onOpen={path => setSelection(previous => ({path, version: (previous?.version ?? 0) + 1}))} />
    </VStack>
    {selection ? <ProjectFilePreview key={selection.version} session={session} project={project} path={selection.path} />
      : <Text as="p" type="supporting" color="secondary">Select a file to preview its text.</Text>}
  </VStack>;
}
