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

const featureApi = /^desktop\/features\/[^/]+\/(?:renderer|host|shared|native|verify)\/api\.ts$/;
const entry = /^desktop\/app\/(?:host\/(?:main|preload)\.ts|renderer\/(?:index|bootstrap)\.tsx|web\/main\.tsx)$/;

const composition = 'desktop/app/composition';

function feature(path: string) {
  return path.startsWith('desktop/features/') ? path.split('/')[2] : undefined;
}

function apiCycles(graph: Map<string, Set<string>>, report: (path: string, message: string) => void) {
  const indices = new Map<string, number>();
  const stack: string[] = [];
  const active = new Set<string>();
  function visit(path: string): number {
    const index = indices.size;
    indices.set(path, index);
    stack.push(path);
    active.add(path);
    let low = index;
    for (const target of graph.get(path) ?? []) {
      const seen = indices.get(target);
      if (seen === undefined) low = Math.min(low, visit(target));
      else if (active.has(target)) low = Math.min(low, seen);
    }
    if (low === index) {
      const apis: string[] = [];
      for (;;) {
        const member = stack.pop()!;
        active.delete(member);
        if (featureApi.test(member)) apis.push(member);
        if (member === path) break;
      }
      if (apis.some(api => feature(api) !== feature(apis[0]))) {
        const message = `cyclic feature APIs: ${apis.sort().join(', ')}`;
        for (const api of apis) report(api, message);
      }
    }
    return low;
  }
  for (const path of graph.keys()) if (featureApi.test(path) && !indices.has(path)) visit(path);
}

export function importRules(root: string, paths: string[], policy: Policy) {
  const patterns = Object.entries(policy.modules).map(([pattern, layer]) => ({parts: pattern.split('/'), layer}));
  const allow = new Map(Object.entries(policy.allow).map(([from, targets]) => [from, targets.map(t => t.split('/'))]));
  const observed = new Map<string, Set<string>>();
  const graph = paths.some(path => featureApi.test(path)) ? new Map<string, Set<string>>() : undefined;
  const enforce = process.env.OMGUI_ENFORCE_FEATURE_API === '1';
  const counts = new Map<string, Map<string, number>>();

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

  function violation(problems: Problem[], path: string, line: number, rule: string, message: string) {
    if (enforce) {
      problems.push([path, line, `${rule}: ${message}`]);
      return;
    }
    const name = sources.get(path)!.name;
    if (!counts.has(rule)) counts.set(rule, new Map());
    const modules = counts.get(rule)!;
    modules.set(name, (modules.get(name) ?? 0) + 1);
  }

  function inspect(file: ts.SourceFile, problems: Problem[]) {
    const path = file.fileName;
    const source = sources.get(path);
    const report = (line: number, message: string) => problems.push([path, line, message]);
    if (!source) return report(1, 'file is outside every module; add it to tooling/lint/imports.json');
    const {name, layer} = source;
    const owner = feature(path);
    if (featureApi.test(path)) {
      for (const statement of file.statements) {
        const star = ts.isExportDeclaration(statement) && !statement.exportClause;
        const defaults = ts.isExportAssignment(statement) ||
          (ts.canHaveModifiers(statement) && ts.getModifiers(statement)?.some(m => m.kind === ts.SyntaxKind.DefaultKeyword)) ||
          (ts.isExportDeclaration(statement) && statement.exportClause &&
            (ts.isNamedExports(statement.exportClause) ? statement.exportClause.elements.some(e => e.name.text === 'default') :
              statement.exportClause.name.text === 'default'));
        if (star || defaults) {
          const {line} = file.getLineAndCharacterOfPosition(statement.getStart(file));
          violation(problems, path, line + 1, 'api-named-exports', 'feature APIs require named exports');
        }
      }
    }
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
      if (graph) {
        const dependency = directory ? extensions.map(ext => `${target}/index${ext}`).find(p => sources.has(p)) : target;
        if (dependency && sources.has(dependency)) {
          if (!graph.has(path)) graph.set(path, new Set());
          graph.get(path)!.add(dependency);
        }
      }
      const other = feature(target);
      if (other && other !== owner) {
        if (name === 'desktop/app/shared') {
          violation(problems, path, line, 'app-shared', `app/shared cannot import ${target}`);
        } else if (name.startsWith('desktop/app/') && name !== composition && !entry.test(path)) {
          violation(problems, path, line, 'app-composition', `only app entry files may import ${target}`);
        } else if (!featureApi.test(target)) {
          violation(problems, path, line, 'feature-api', `import ${dest.name}/api instead of ${target}`);
        }
      }
      if (owner && dest.name === 'desktop/app/host' && target !== 'desktop/app/host/api.ts') {
        violation(problems, path, line, 'app-host-api', `feature cannot import ${target}`);
      }
      if (dest.name === composition && name !== composition) {
        if (!entry.test(path) && !posix.basename(path).includes('.test.')) {
          report(line, `only app entries and tests can import ${composition}`);
        }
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
      if (featureApi.test(target) || dest.name === 'desktop/app/shared') return;
      const parts = dest.name.split('/');
      if (!allow.get(name)?.some(pattern => pattern.length === parts.length && matches(pattern, parts))) {
        report(line, `${name} cannot import ${dest.name}: '${specifier}' (not in allow)`);
      }
    });
  }
  let remaining = sources.size;
  function check(file: ts.SourceFile, problems: Problem[]) {
    inspect(file, problems);
    if (--remaining) return;
    if (graph) apiCycles(graph, (path, message) => violation(problems, path, 1, 'api-cycle', message));
    for (const [rule, modules] of counts) {
      const total = [...modules.values()].reduce((a, b) => a + b);
      const details = [...modules].sort().map(([name, count]) => `${name}=${count}`);
      console.error(`[feature API report] ${rule}: ${total} (${details.join(', ')})`);
    }
  }
  return {sources, check, observed};
}
