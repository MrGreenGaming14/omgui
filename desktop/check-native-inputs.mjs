// Validate the selector without loading the addon or executing test modules.
import {readFileSync, statSync} from 'node:fs';
import {dirname, relative, resolve, sep} from 'node:path';
import {fileURLToPath} from 'node:url';
import ts from 'typescript';

const root = fileURLToPath(new URL('../', import.meta.url));
const inputs = JSON.parse(readFileSync(0, 'utf8'));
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
    if (!url && !spec.startsWith('.')) return; // Node builtins and npm packages
    const path = resolve(dirname(file), spec);
    if (path === resolve(root, 'desktop/native/omgui_app.node')) return;
    const target = url ? path : ts.resolveModuleName(spec, file, {
      moduleResolution: ts.ModuleResolutionKind.Bundler,
      allowJs: true,
    }, ts.sys).resolvedModule?.resolvedFileName;
    if (!target) throw new Error(`${file}: unresolved native input ${spec}`);
    paths.add(relative(root, target).split(sep).join('/') + (statSync(target).isDirectory() ? '/' : ''));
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

for (const [name, registered] of Object.entries(inputs)) {
  const pending = new Set([`desktop/native/${name}`]);
  for (const file of pending) {
    for (const path of dependencies(resolve(root, file))) {
      if (!registered.some(input => input === path || (input.endsWith('/') && path.startsWith(input)))) {
        throw new Error(`${name}: register ${path} (read by ${file}) in scripts/ci_electron.py`);
      }
      if (/\.[cm]?[jt]sx?$/.test(path)) pending.add(path);
    }
  }
}
console.log(`Checked local imports and fixture URLs for ${Object.keys(inputs).length} native test files.`);
