import ts from 'typescript';
import {comments, rule} from './comments.ts';
import type {Policy} from './imports.ts';
import {importRules} from './imports.ts';
import {scenarioSources} from './input.ts';
import {checkPlatform, platformSource} from './platform.ts';
import {checkRustPath, rustPlatformRule} from './rust-platform.ts';

export type Problem = [path: string, line: number, message: string];

interface Options {
  comments: boolean;
  input?: boolean;
  platform?: boolean;
  rustPlatform?: boolean;
  policy?: Policy;
  root: string;
}

export function scan(paths: string[], read: (path: string) => string | undefined, options: Options) {
  const problems: Problem[] = [];
  const imports = options.policy && importRules(options.root, paths, options.policy);
  const scenarios = options.input && scenarioSources(paths);
  function inspect(path: string, checkScenario: boolean) {
    const kind = options.comments ? rule(path) : undefined;
    if (kind === 'document' || kind === 'unknown') {
      problems.push([path, 0, kind === 'document' ? 'prose document; delete it' :
        'no comment rule for this file type; add one to tooling/lint/comments.ts']);
      return;
    }
    const checkImports = imports?.sources.has(path);
    const checkHost = options.platform && platformSource(path);
    const checkRust = options.rustPlatform && checkRustPath(path);
    if (!kind && !checkImports && !checkScenario && !checkHost && !checkRust) return;
    const text = read(path);
    if (text === undefined) {
      problems.push([path, 0, 'not UTF-8 text']);
      return;
    }
    const parse = checkImports || checkScenario || checkHost || (kind === 'js' && (text.includes('//') || text.includes('/*')));
    const file = parse ? ts.createSourceFile(path, text, ts.ScriptTarget.Latest) : undefined;
    const rust = checkRust ? rustPlatformRule(path, text, problems) : undefined;
    if (kind || rust) comments(path, kind, text, file, problems, rust?.code);
    rust?.check();
    if (checkImports && file) imports?.check(file, problems);
    if (checkHost && file) checkPlatform(file, problems);
    if (checkScenario && file && scenarios) scenarios.check(file, problems);
  }
  if (scenarios) for (const path of scenarios.sources) inspect(path, true);
  for (const path of paths) if (!scenarios || !scenarios.sources.has(path)) inspect(path, false);
  problems.sort(([a, i, x], [b, j, y]) => a < b ? -1 : a > b ? 1 : i - j || x.localeCompare(y));
  return {problems, observed: imports?.observed};
}
