import {readFileSync, statSync} from 'node:fs';
import {dirname, relative, resolve, sep} from 'node:path';
import {fileURLToPath, pathToFileURL} from 'node:url';
import ts from 'typescript';

const root = fileURLToPath(new URL('../../', import.meta.url));
const outputs = new Set(['omgui_app.node', 'omgui-files', 'omgui-bridge', 'omgui-bridge.exe']
  .map(name => resolve(root, 'desktop/native', name)));
const {tests, edges} = JSON.parse(readFileSync(0, 'utf8'));
const declared = new Map();
for (const [input, consumer] of edges) {
  if (!declared.has(consumer)) declared.set(consumer, new Set());
  declared.get(consumer).add(input);
}
const cache = new Map();

function dependencies(file) {
  if (cache.has(file)) return cache.get(file);
  const source = ts.createSourceFile(file, readFileSync(file, 'utf8'), ts.ScriptTarget.Latest);
  const paths = new Set();
  function record(arg, url = false) {
    if (!ts.isStringLiteralLike(arg)) {
      throw new Error(`${file}: use a literal local import or fixture URL so CI can check it`);
    }
    const spec = arg.text;
    if (url ? /^(?:[a-z][\w+.-]*:|\/)/i.test(spec) || /^[?#]/.test(spec) || !spec : !/^\.{1,2}(?:\/|$)/.test(spec)) return;
    const path = url ? fileURLToPath(new URL(spec, pathToFileURL(file))) : resolve(dirname(file), spec);
    if (outputs.has(path)) return;
    const target = url ? path : ts.resolveModuleName(spec, file, {
      moduleResolution: ts.ModuleResolutionKind.Bundler,
      allowJs: true,
    }, ts.sys).resolvedModule?.resolvedFileName;
    if (!target) throw new Error(`${file}: unresolved native input ${spec}`);
    const input = relative(root, target).split(sep).join('/').replace(/\/$/, '');
    if (!input || input === '..' || input.startsWith('../')) return;
    const directory = statSync(target).isDirectory();
    const consumer = relative(root, file).split(sep).join('/');
    if (directory && (!input.includes('/') || consumer.startsWith(`${input}/`))) return;
    const edge = directory ? `${input}/` : input;
    if (input !== consumer && !declared.get(consumer)?.has(edge)) {
      throw new Error(`${consumer}: verification graph misses native input ${edge}`);
    }
    if (!directory && /\.[cm]?[jt]sx?$/.test(target)) paths.add(target);
  }
  function visit(node) {
    if (ts.isImportDeclaration(node) || (ts.isExportDeclaration(node) && node.moduleSpecifier)) {
      record(node.moduleSpecifier);
    } else if (ts.isCallExpression(node)) {
      const fn = node.expression;
      if (fn.kind === ts.SyntaxKind.ImportKeyword || (ts.isIdentifier(fn) && ['tsImport', 'require'].includes(fn.text))) {
        record(node.arguments[0]);
      } else if (ts.isCallExpression(fn) && ts.isIdentifier(fn.expression) && fn.expression.text === 'createRequire'
          && ts.isStringLiteralLike(node.arguments[0])) {
        record(node.arguments[0]);
      }
    } else if (ts.isNewExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === 'URL'
        && node.arguments?.[1]?.getText(source) === 'import.meta.url') {
      record(node.arguments[0], true);
    }
    ts.forEachChild(node, visit);
  }
  visit(source);
  cache.set(file, paths);
  return paths;
}

for (const test of tests) {
  const pending = new Set([resolve(root, test)]);
  for (const file of pending) {
    for (const path of dependencies(file)) pending.add(path);
  }
}
console.log(`Checked local imports and fixture URLs for ${tests.length} native test files.`);
