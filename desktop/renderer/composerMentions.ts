import {useEffect, useMemo, useState} from 'react';
import {isProjectFileSearchQuery, type ProjectFileSearchResult} from '../shared/projectFiles';
import type {ComposerSuggestion} from './ComposerSuggestions';

const maxMentionQuery = 256;
const mentionPrefix = /(?:^|\s)@(?:"([^"\r\n]*)|([^\s"@]*))$/u;
const quotedTail = /^[^"\r\n]*"?/u;
const bareTail = /^[^\s"@]*/u;

export function mentionCompletion(text: string, start: number, end: number) {
  if (start !== end) return null;
  const offset = Math.max(0, start - maxMentionQuery - 3);
  const match = mentionPrefix.exec(text.slice(offset, start));
  if (!match) return null;
  const query = match[1] ?? match[2];
  if (query.length > maxMentionQuery) return null;
  const left = offset + match.index + (match[0].startsWith('@') ? 0 : 1);
  if (left > 0 && !/\s/u.test(text[left - 1])) return null;
  const suffix = (match[1] === undefined ? bareTail : quotedTail).exec(text.slice(start, start + maxMentionQuery + 1))![0];
  if (suffix.length > maxMentionQuery) return null;
  return {start: left, end: end + suffix.length, query};
}

export function projectMention(path: string) {
  // The harness grammar can quote space and @, but quotes cannot be escaped.
  if (path.includes('"')) return undefined;
  return /[\s@]/u.test(path) ? `@"${path}"` : `@${path}`;
}

export function mentionTrigger(text: string, start: number, end: number) {
  const before = start > 0 && !/\s/u.test(text[start - 1]) ? ' ' : '';
  const after = text[end] && !/\s/u.test(text[end]) ? ' ' : '';
  return {value: `${before}@${after}`, caret: start + before.length + 1};
}

const noRows: readonly ComposerSuggestion[] = [];

export function useProjectSuggestions(session: string | null, project: string | null | undefined, query: string | undefined) {
  const [finished, setFinished] = useState<{session: string; project: string; query: string; result: ProjectFileSearchResult}>();
  const searchable = !!session && !!project && !!query && isProjectFileSearchQuery(query);
  useEffect(() => {
    if (!searchable || !session || !project || !query) return;
    let cancelled = false;
    const timer = window.setTimeout(() => {
      void window.omgui.searchProjectFiles(session, query)
        .catch((): ProjectFileSearchResult => ({status: 'unavailable'}))
        .then(result => {
          if (!cancelled) setFinished({session, project, query, result});
        });
    }, 120);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [session, project, query, searchable]);
  const result = searchable && finished?.session === session && finished.project === project && finished.query === query
    ? finished.result : undefined;
  const rows = useMemo(() => {
    if (!result || result.status === 'unavailable') return noRows;
    const matches: ComposerSuggestion[] = [];
    for (const path of result.paths) {
      if (!path.includes('"')) matches.push({key: path, label: path});
    }
    return matches;
  }, [result]);
  const status = query === undefined ? undefined
    : query === '' ? 'Type to find project files.'
    : !searchable ? 'Enter a path relative to this project.'
    : !result ? 'Searching project files…'
    : result.status === 'unavailable' ? 'This project’s files are unavailable.'
    : result.status === 'partial' ? result.limit === 'traversal'
      ? 'Search stopped early. Try a project-relative folder path.'
      : 'More matches are available. Refine your search.'
    : !rows.length ? 'No matching project files.' : undefined;
  return {rows, status};
}
