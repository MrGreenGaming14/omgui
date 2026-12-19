import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import ts from 'typescript';
import {git} from '../verification/discovery-git.ts';
import {scriptFile, testFilename} from '../verification/discovery-tests.ts';
import {product} from '../verification/graph.ts';

export const policy = '.github/ci/mutation-equivalents.json';

export function language(path: string) {
  if (path.startsWith('tooling/lint/') && path.endsWith('.ts') && !path.endsWith('.d.ts') && !testFilename.test(path)) return 'lint';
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

function desktop(file: string, text: string, changed: Set<number> | undefined, emit: (edit: Edit) => void) {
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
    if (ts.isTypeNode(node) || ts.isInterfaceDeclaration(node) ||
      (ts.canHaveModifiers(node) && ts.getModifiers(node)?.some(m => m.kind === ts.SyntaxKind.DeclareKeyword))) return;
    if (scope === source) scope = node;
    function replace(token: ts.Node, replacement: string) {
      const pos = token.getStart(source);
      const line = source.getLineAndCharacterOfPosition(pos).line + 1;
      if (changed && !changed.has(line)) return;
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

function generatedHeader(source: Buffer) {
  const header = source.toString('utf8', 0, 2048).match(/^(?:\s|\/\/[^\n]*|\/\*[\s\S]*?\*\/)*/)![0];
  return /^\s*(?:\/\/|\/\*+|\*)\s*(?:@generated\b|(?:code\s+)?(?:auto[- ]?)?generated\b[^\n]*\bdo not edit\b)/im.test(header);
}

export function candidates(root: string, base: string, paths: Map<string, string>, untracked: Set<string>, full = new Set<string>()) {
  const files = new Map<string, Buffer>();
  const lines = new Map<string, Set<number>>();
  const mutants: Mutant[] = [];
  const rust: string[] = [];
  const go: string[] = [];
  const options = {cwd: root, encoding: 'utf8', maxBuffer: 128 * 1024 * 1024} as const;
  const hashes = new Map<string, string>();
  function add({File: file, Line: line, Start: start, End: end, Scope, Limit, Before, Replacement: replacement}: Edit, genre = Before) {
    const source = files.get(file)!;
    if (source.toString('utf8', start, end) !== Before) throw new Error(`Invalid mutation span in ${file}:${line}`);
    if (Before === replacement) return;
    const id = `${file}:${Scope}:${Limit}`;
    let span = hashes.get(id);
    if (!span) {
      const column = Scope ? Scope - source.lastIndexOf(10, Scope - 1) - 1 : 0;
      span = `${hash(source.subarray(Scope, Limit))}:${Limit - Scope}:${column}`;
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
    if (!source.length || generatedHeader(source)) continue;
    const kind = language(file);
    if (!untracked.has(file) && !full.has(file) && (!old || language(old) === kind)) {
      const patch = git(root, 'diff', '--no-renames', '--no-ext-diff', '--no-textconv', '-U0',
        old ? `${base}:${old}` : base, '--', `:(literal)${file}`);
      const changed = new Set<number>();
      for (const [, first, count] of patch.matchAll(/^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@/gm)) {
        for (let i = 0; i < Number(count ?? 1); i++) changed.add(Number(first) + i);
      }
      if (!changed.size) continue;
      lines.set(file, changed);
    }
    files.set(file, source);
    switch (kind) {
      case 'lint':
      case 'desktop': desktop(file, source.toString(), lines.get(file), add); break;
      case 'go': go.push(file); break;
      case 'rust': rust.push('--file', file.replace(/[*?[\]{}\\]/g, '\\$&')); break;
    }
  }
  if (go.length) {
    const helper = fileURLToPath(new URL('.', import.meta.url));
    const edits: Edit[] = JSON.parse(execFileSync('go', ['run', '-C', helper, '-mod=readonly', '.', root, ...go], {
      ...options, env: {...process.env, GOWORK: 'off'},
    }));
    for (const edit of edits) {
      const changed = lines.get(edit.File);
      if (!changed || changed.has(edit.Line)) add(edit);
    }
  }
  if (rust.length) {
    const pins = JSON.parse(readFileSync(new URL('../toolchains.json', import.meta.url), 'utf8'));
    const version = execFileSync('cargo', ['mutants', '--version'], options).trim();
    if (version !== `cargo-mutants ${pins.mutants}`) throw new Error(`Expected cargo-mutants ${pins.mutants}, found ${version}`);
    const edits: RustEdit[] = JSON.parse(execFileSync('cargo', ['mutants', '--no-config', '--workspace', '--list', '--json', ...rust], options));
    const offsets = new Map<string, number[]>();
    for (const edit of edits) {
      const {file, span, genre, replacement} = edit;
      const found = files.get(file);
      if (!found) continue;
      const source: Buffer = found;
      const changed = lines.get(file);
      let line = span.start.line;
      if (changed) {
        const last = span.end.line - Number(span.end.column === 1);
        while (line <= last && !changed.has(line)) line++;
        if (line > last) continue;
      }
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
      add({File: file, Line: line, Start: start, End: end, Scope: offset(scope.start), Limit: offset(scope.end),
        Before: source.toString('utf8', start, end), Replacement: replacement}, `${edit.function?.function_name ?? ''}:${genre}`);
    }
  }
  return {files, mutants};
}
