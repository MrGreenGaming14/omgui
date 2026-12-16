import {execFileSync, spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {readFileSync, writeFileSync} from 'node:fs';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import ts from 'typescript';
import {git} from '../verification/discovery-git.ts';
import {scriptFile} from '../verification/discovery-tests.ts';
import {product} from '../verification/graph.ts';

export const policy = '.github/ci/mutation-equivalents.json';

export function language(path: string) {
  if (scriptFile.test(path) && product(path) && !/\.d\.[cm]?ts$/.test(path)) return 'desktop';
  if (path.startsWith('netd/') && path.endsWith('.go') && !path.endsWith('_test.go')) return 'go';
  if (path.endsWith('.rs') && !/(?:^|\/)(?:tests?|benches|examples|fixtures)\/|(?:^|[/_])tests?\.rs$/.test(path)) return 'rust';
}

export function hash(value: string | Buffer) {
  return createHash('sha256').update(value).digest('hex');
}

export interface Mutant {
  key: string;
  file: string;
  line: number;
  start: number;
  end: number;
  replacement: string;
}

interface Point {line: number; column: number}
interface Span {start: Point; end: Point}
interface RustEdit {file: string; span: Span; function?: {span: Span; function_name: string}; genre: string; replacement: string}
interface Edit {File: string; Line: number; Start: number; End: number; Scope: number; Limit: number; Before: string; Replacement: string}

const operators = new Map(Object.entries({
  '===': '!==', '!==': '===', '==': '!=', '!=': '==', '<': '<=', '>': '>=', '<=': '<', '>=': '>',
  '&&': '||', '||': '&&', '+': '-', '-': '+', '*': '/', '/': '*',
}));

function desktop(file: string, text: string, changed: Set<number>, emit: (edit: Edit) => void) {
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.Latest);
  const starts = source.getLineStarts();
  const bytes = [0];
  function offset(pos: number) {
    const {line} = source.getLineAndCharacterOfPosition(pos);
    while (bytes.length <= line) {
      const i = bytes.length;
      bytes.push(bytes[i - 1] + Buffer.byteLength(text.slice(starts[i - 1], starts[i])));
    }
    return bytes[line] + Buffer.byteLength(text.slice(starts[line], pos));
  }
  function visit(node: ts.Node, scope: ts.Node) {
    if (ts.isTypeNode(node)) return;
    if (scope === source) scope = node;
    function replace(token: ts.Node, replacement: string) {
      const pos = token.getStart(source);
      const line = source.getLineAndCharacterOfPosition(pos).line + 1;
      if (!changed.has(line)) return;
      emit({File: file, Line: line, Start: offset(pos), End: offset(token.end), Scope: offset(scope.getStart(source)),
        Limit: offset(scope.end), Before: token.getText(source), Replacement: replacement});
    }
    if (ts.isBinaryExpression(node)) {
      const replacement = operators.get(node.operatorToken.getText(source));
      if (replacement) replace(node.operatorToken, replacement);
    } else if (ts.isPrefixUnaryExpression(node) && node.operator === ts.SyntaxKind.ExclamationToken) {
      replace(node.getFirstToken(source)!, '');
    } else if (node.kind === ts.SyntaxKind.TrueKeyword || node.kind === ts.SyntaxKind.FalseKeyword) {
      replace(node, node.kind === ts.SyntaxKind.TrueKeyword ? 'false' : 'true');
    } else if (ts.isNumericLiteral(node)) {
      replace(node, Number(node.text) === 0 ? '1' : '0');
    }
    ts.forEachChild(node, child => visit(child, scope));
  }
  ts.forEachChild(source, child => visit(child, source));
}

export function candidates(root: string, base: string, paths: Map<string, string>, untracked: Set<string>, scratch: string) {
  const files = new Map<string, Buffer>();
  const lines = new Map<string, Set<number>>();
  const mutants: Mutant[] = [];
  const rust: string[] = [];
  const go: string[] = [];
  const options = {cwd: root, encoding: 'utf8', maxBuffer: 128 * 1024 * 1024} as const;
  const hashes = new Map<string, string>();
  function add({File: file, Line: line, Start: start, End: end, Scope, Limit, Before, Replacement: replacement}: Edit, genre = Before) {
    if (!lines.get(file)?.has(line)) return;
    const source = files.get(file)!;
    if (source.toString('utf8', start, end) !== Before) throw new Error(`Invalid mutation span in ${file}:${line}`);
    if (Before === replacement) return;
    const id = `${file}:${Scope}:${Limit}`;
    let span = hashes.get(id);
    if (!span) {
      span = hash(source.subarray(Scope, Limit));
      hashes.set(id, span);
    }
    const key = `${file}:${span}:${start - Scope}:${genre}→${replacement}`;
    mutants.push({key, file, line, start, end, replacement});
  }
  const generated = new Set<string>();
  if (paths.size) {
    const attrs = execFileSync('git', ['check-attr', '-z', '--stdin', 'linguist-generated'], {
      ...options, input: [...paths.keys()].join('\0') + '\0',
    }).split('\0');
    for (let i = 0; attrs[i]; i += 3) if (/^(?:set|true)$/.test(attrs[i + 2])) generated.add(attrs[i]);
  }
  for (const [file, old] of paths) {
    if (generated.has(file)) continue;
    const source = readFileSync(join(root, file));
    if (/^\s*(?:\/\/|\/\*+|\*)\s*(?:@generated\b|(?:code\s+)?generated\b.*(?:by\b|do not edit)|auto[- ]?generated\b)/im.test(source.toString('utf8', 0, 2048))) continue;
    files.set(file, source);
    const diff = ['diff', '-M', '--no-ext-diff', '--no-textconv', '-U0'];
    let patch;
    if (untracked.has(file)) {
      const result = spawnSync('git', [...diff, '--no-index', '--', '/dev/null', file], options);
      if (result.error) throw result.error;
      if (result.status !== 1) throw new Error(`Cannot diff ${file}: ${result.stderr}`);
      patch = result.stdout;
    } else patch = git(root, ...diff, base, '--', ...(old ? [`:(literal)${old}`] : []), `:(literal)${file}`);
    const changed = new Set<number>();
    for (const [, first, count] of patch.matchAll(/^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@/gm)) {
      for (let i = 0; i < Number(count ?? 1); i++) changed.add(Number(first) + i);
    }
    lines.set(file, changed);
    if (!changed.size) continue;
    switch (language(file)) {
      case 'desktop': desktop(file, source.toString(), changed, add); break;
      case 'go': go.push(file); break;
      case 'rust': rust.push(patch); break;
    }
  }
  if (go.length) {
    const helper = fileURLToPath(new URL('.', import.meta.url));
    const edits: Edit[] = JSON.parse(execFileSync('go', ['run', '-C', helper, '-mod=readonly', '.', root, ...go], options));
    for (const edit of edits) add(edit);
  }
  if (rust.length) {
    const pins = JSON.parse(readFileSync(new URL('../toolchains.json', import.meta.url), 'utf8'));
    const version = execFileSync('cargo', ['mutants', '--version'], options).trim();
    if (version !== `cargo-mutants ${pins.mutants}`) throw new Error(`Expected cargo-mutants ${pins.mutants}, found ${version}`);
    const patch = join(scratch, 'changes.diff');
    writeFileSync(patch, rust.join(''));
    const edits: RustEdit[] = JSON.parse(execFileSync('cargo', ['mutants', '--no-config', '--workspace', '--list', '--json', '--in-diff', patch], options));
    const offsets = new Map<string, number[]>();
    for (const edit of edits) {
      const {file, span, genre, replacement} = edit;
      const source = files.get(file)!;
      let starts = offsets.get(file);
      if (!starts) {
        starts = [0];
        for (let i = 0; i < source.length; i++) if (source[i] === 10) starts.push(i + 1);
        offsets.set(file, starts);
      }
      function offset({line, column}: Point) {
        let pos = starts![line - 1];
        for (let i = 1; i < column; i++) {
          pos++;
          while ((source[pos] & 0xc0) === 0x80) pos++;
        }
        return pos;
      }
      const start = offset(span.start);
      const end = offset(span.end);
      const scope = edit.function?.span ?? span;
      const changed = lines.get(file)!;
      let last = span.end.line - Number(span.end.column === 1);
      while (last >= span.start.line && changed.has(last)) last--;
      if (last >= span.start.line) continue;
      add({File: file, Line: span.start.line, Start: start, End: end, Scope: offset(scope.start), Limit: offset(scope.end),
        Before: source.toString('utf8', start, end), Replacement: replacement}, `${edit.function?.function_name ?? ''}:${genre}`);
    }
  }
  return {files, mutants};
}
