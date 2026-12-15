import ts from 'typescript';
import {comments, rule} from './comments.ts';
import type {Policy} from './imports.ts';
import {importRules} from './imports.ts';

export type Problem = [path: string, line: number, message: string];

interface Options {
  comments: boolean;
  policy?: Policy;
  root: string;
}

export function scan(paths: string[], read: (path: string) => string | undefined, options: Options) {
  const problems: Problem[] = [];
  const imports = options.policy && importRules(options.root, paths, options.policy);
  for (const path of paths) {
    const kind = options.comments ? rule(path) : undefined;
    if (kind === 'document' || kind === 'unknown') {
      problems.push([path, 0, kind === 'document' ? 'prose document; delete it' :
        'no comment rule for this file type; add one to tooling/lint/comments.ts']);
      continue;
    }
    const checkImports = imports?.sources.has(path);
    if (!kind && !checkImports) continue;
    const text = read(path);
    if (text === undefined) {
      problems.push([path, 0, 'not UTF-8 text']);
      continue;
    }
    const parse = checkImports || (kind === 'js' && (text.includes('//') || text.includes('/*')));
    const file = parse ? ts.createSourceFile(path, text, ts.ScriptTarget.Latest) : undefined;
    if (kind) comments(path, kind, text, file, problems);
    if (checkImports && file) imports?.check(file, problems);
  }
  problems.sort(([a, i, x], [b, j, y]) => a < b ? -1 : a > b ? 1 : i - j || x.localeCompare(y));
  return {problems, observed: imports?.observed};
}
