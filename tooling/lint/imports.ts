import {statSync} from 'node:fs';
import {isBuiltin} from 'node:module';
import {join, posix} from 'node:path';
import ts from 'typescript';
import type {Problem} from './scan.ts';

export interface Policy {
  modules: Record<string, string>;
  layers: Record<string, string[]>;
  typeOnlyAcross: string[][];
  allow: Record<string, string[]>;
}

const excluded = /^desktop\/(?:node_modules|dist|native)(?:\/|$)/;
const extensions = ['.ts', '.tsx', '.mts', '.mjs', '.js', '.cjs', '.css', '.json'];
const browserLayers = ['renderer', 'web', 'shared'];

function matches(pattern: string[], parts: string[]) {
  return pattern.length <= parts.length && pattern.every((part, i) => part === '*' || part === parts[i]);
}

function metaURL(node?: ts.Expression) {
  return node && ts.isPropertyAccessExpression(node) && node.name.text === 'url' &&
    ts.isMetaProperty(node.expression) && node.expression.keywordToken === ts.SyntaxKind.ImportKeyword &&
    node.expression.name.text === 'meta';
}

function allTypes(elements: readonly (ts.ImportSpecifier | ts.ExportSpecifier)[]) {
  return elements.length > 0 && elements.every(element => element.isTypeOnly);
}

export function references(file: ts.SourceFile, check: (line: number, name: string, typeOnly: boolean, url: boolean) => void) {
  function add(node: ts.Node, target?: ts.Expression, typeOnly = false, url = false) {
    if (!target || !ts.isStringLiteralLike(target)) return;
    const {line} = file.getLineAndCharacterOfPosition(node.getStart(file));
    check(line + 1, target.text, typeOnly, url);
  }
  function visit(node: ts.Node) {
    if (ts.isImportDeclaration(node)) {
      const clause = node.importClause;
      const bindings = clause?.namedBindings;
      add(node, node.moduleSpecifier, clause?.isTypeOnly ||
        (bindings && !clause.name && ts.isNamedImports(bindings) && allTypes(bindings.elements)));
    } else if (ts.isExportDeclaration(node)) {
      const clause = node.exportClause;
      add(node, node.moduleSpecifier, node.isTypeOnly || (clause && ts.isNamedExports(clause) && allTypes(clause.elements)));
    } else if (ts.isImportEqualsDeclaration(node) && ts.isExternalModuleReference(node.moduleReference)) {
      add(node, node.moduleReference.expression, node.isTypeOnly);
    } else if (ts.isImportTypeNode(node) && ts.isLiteralTypeNode(node.argument)) {
      add(node, node.argument.literal, true);
    } else if (ts.isCallExpression(node)) {
      const {expression, arguments: [target, base]} = node;
      if (expression.kind === ts.SyntaxKind.ImportKeyword || (ts.isIdentifier(expression) &&
        (expression.text === 'require' || (expression.text === 'tsImport' && metaURL(base))))) add(node, target);
    } else if (ts.isNewExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === 'URL' &&
      metaURL(node.arguments?.[1])) {
      add(node, node.arguments?.[0], false, true);
    }
    ts.forEachChild(node, visit);
  }
  visit(file);
}

export function importRules(root: string, paths: string[], policy: Policy) {
  const patterns = Object.entries(policy.modules).map(([pattern, layer]) => ({parts: pattern.split('/'), layer}));
  const allow = new Map(Object.entries(policy.allow).map(([from, targets]) => [from, targets.map(t => t.split('/'))]));
  const observed = new Map<string, Set<string>>();

  function locate(path: string) {
    const parts = path.split('/');
    const match = patterns.find(pattern => matches(pattern.parts, parts));
    if (match) return {name: parts.slice(0, match.parts.length).join('/'), layer: match.layer};
  }

  const sources = new Map(paths.filter(path => path.startsWith('desktop/') && !excluded.test(path) && /\.(?:[cm]?[jt]s|[jt]sx)$/.test(path))
    .map(path => [path, locate(path)]));
  const stat = (path: string) => statSync(join(root, path), {throwIfNoEntry: false});
  function resolve(path: string, relative: string) {
    const target = posix.join(posix.dirname(path), relative).replace(/\/$/, '');
    if (target === '..' || target.startsWith('../')) return;
    if (excluded.test(target) || sources.has(target)) return {target, directory: false};
    const info = stat(target);
    if (info?.isDirectory()) return {target, directory: true};
    if (!relative.endsWith('/')) {
      if (info?.isFile()) return {target, directory: false};
      for (const ext of extensions) {
        const candidate = target + ext;
        if (sources.has(candidate) || stat(candidate)?.isFile()) return {target: candidate, directory: false};
      }
    }
    if (extensions.some(ext => sources.has(`${target}/index${ext}`))) return {target, directory: true};
  }

  function check(file: ts.SourceFile, problems: Problem[]) {
    const path = file.fileName;
    const source = sources.get(path);
    const report = (line: number, message: string) => problems.push([path, line, message]);
    if (!source) return report(1, 'file is outside every module; add it to tooling/lint/imports.json');
    const {name, layer} = source;
    references(file, (line, specifier, typeOnly, url) => {
      let relative = specifier;
      if (url) {
        if (/^(?:[a-z][\w+.\-]*:|\/)/i.test(specifier)) return;
        try {
          relative = decodeURIComponent(specifier.split(/[?#]/, 1)[0]) || posix.basename(path);
        } catch {
          return report(line, `import does not resolve: '${specifier}'`);
        }
      } else if (!/^\.{1,2}(?:\/|$)/.test(specifier)) {
        if (browserLayers.includes(layer) && !typeOnly && !posix.basename(path).includes('.test.') &&
          (specifier.startsWith('node:') || isBuiltin(specifier) || /^electron(?:\/|$)/.test(specifier))) {
          report(line, `${layer} cannot import runtime package '${specifier}'`);
        }
        return;
      }
      const resolved = resolve(path, relative);
      if (!resolved) return report(line, `import does not resolve: '${specifier}'`);
      const {target, directory} = resolved;
      if ((!target.startsWith('desktop/') && !target.startsWith('tooling/')) || excluded.test(target)) return;
      const dest = sources.get(target) ?? locate(target);
      if (!dest) {
        if (!directory) report(line, `import does not resolve: '${specifier}'`);
        return;
      }
      if (dest.name === 'tooling/driver' && posix.basename(path).includes('.test.')) return;
      if (!policy.layers[layer].includes(dest.layer) &&
        !(typeOnly && policy.typeOnlyAcross.some(([from, to]) => from === layer && to === dest.layer))) {
        report(line, `${layer} cannot import ${dest.layer}: '${specifier}' (${dest.name})`);
      }
      if (name === dest.name || (name.startsWith('desktop/features/') && dest.name.startsWith(posix.dirname(name) + '/'))) return;
      if (!observed.has(name)) observed.set(name, new Set());
      observed.get(name)!.add(dest.name);
      const parts = dest.name.split('/');
      if (!allow.get(name)?.some(pattern => pattern.length === parts.length && matches(pattern, parts))) {
        report(line, `${name} cannot import ${dest.name}: '${specifier}' (not in allow)`);
      }
    });
  }
  return {sources, check, observed};
}
