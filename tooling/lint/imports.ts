import {readdirSync, statSync} from 'node:fs';
import {isBuiltin} from 'node:module';
import {join, posix} from 'node:path';
import ts from 'typescript';
import type {Problem} from './scan.ts';

export interface Policy {
  modules: Record<string, string>;
  layers: Record<string, string[]>;
  typeOnlyAcross: string[][];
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

export function references(file: ts.SourceFile, check: (line: number, name: string, typeOnly: boolean, url: boolean, node: ts.Node) => void) {
  function add(node: ts.Node, target?: ts.Expression, typeOnly = false, url = false) {
    if (!target || !ts.isStringLiteralLike(target)) return;
    const {line} = file.getLineAndCharacterOfPosition(node.getStart(file));
    check(line + 1, target.text, typeOnly, url, node);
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

const featureBoundary = /^desktop\/features\/[^/]+\/(?:renderer|host|shared|native|verify)\/(?:api|wiring)\.ts$/;
function importsSlots(node: ts.Node) {
  if (ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) {
    const bindings = ts.isImportDeclaration(node) ? node.importClause?.namedBindings : node.exportClause;
    if (!bindings || (!ts.isNamedImports(bindings) && !ts.isNamedExports(bindings))) return true;
    return bindings.elements.some(element => /[Ss]lot|^provide[A-Z]/.test((element.propertyName ?? element.name).text));
  }
  if (ts.isImportTypeNode(node) && node.qualifier && ts.isIdentifier(node.qualifier)) return /[Ss]lot|^provide[A-Z]/.test(node.qualifier.text);
  return true;
}

function rendererDeclaration(node: ts.Statement) {
  if (ts.isInterfaceDeclaration(node) || ts.isTypeAliasDeclaration(node)) return true;
  if (ts.isImportDeclaration(node)) {
    const clause = node.importClause;
    const bindings = clause?.namedBindings;
    return clause?.isTypeOnly || (bindings && !clause.name && ts.isNamedImports(bindings) && allTypes(bindings.elements));
  }
  return ts.isExportDeclaration(node) && (node.isTypeOnly || (node.exportClause &&
    ts.isNamedExports(node.exportClause) && allTypes(node.exportClause.elements)));
}

const rendererFeatureApi = /^desktop\/features\/[^/]+\/renderer\/api\.ts$/;
const sharedFeatureApi = /^desktop\/features\/[^/]+\/shared\/api\.ts$/;
const entry = /^desktop\/app\/(?:host\/(?:main|preload|webActions)\.ts|renderer\/(?:index|bootstrap)\.tsx|web\/main\.tsx)$/;

const composition = 'desktop/app/composition';

const extensionLists = new Map([
  [`${composition}/extensions.ts`, 'shared'],
  ['desktop/app/renderer/index.tsx', 'renderer'],
  ['desktop/app/host/webActions.ts', 'host'],
]);

function bundledRegistration(file: ts.SourceFile) {
  const layer = extensionLists.get(file.fileName);
  if (!layer) return;
  const declaration = file.statements.find((node): node is ts.ImportDeclaration =>
    ts.isImportDeclaration(node) && ts.isStringLiteral(node.moduleSpecifier) &&
    node.moduleSpecifier.text.replace(/\.ts$/, '') === `../../features/jam/${layer}/wiring`);
  const bindings = declaration?.importClause?.namedBindings;
  if (!declaration || !bindings || !ts.isNamedImports(bindings) || bindings.elements.length !== 1) return;
  const binding = bindings.elements[0];
  if (binding.propertyName || binding.name.text !== 'jamExtension') return;
  for (const node of file.statements) {
    if (!ts.isVariableStatement(node) || !(node.declarationList.flags & ts.NodeFlags.Const)) continue;
    for (const {name, initializer} of node.declarationList.declarations) {
      if (!ts.isIdentifier(name) || name.text !== 'bundledExtensions' || !initializer || !ts.isArrayLiteralExpression(initializer)) continue;
      const item = initializer.elements.find(element => ts.isIdentifier(element) && element.text === binding.name.text);
      if (item) return new Set<ts.Node>([declaration.moduleSpecifier, binding.name, item]);
    }
  }
}

function feature(path: string) {
  return path.startsWith('desktop/features/') ? path.split('/')[2] : undefined;
}

type FeatureGraph = Map<string, Map<string, {path: string; line: number}>>;

function apiCycles(graph: FeatureGraph, problems: Problem[]) {
  const indices = new Map<string, number>();
  const stack: string[] = [];
  const active = new Set<string>();
  function visit(path: string): number {
    const index = indices.size;
    indices.set(path, index);
    stack.push(path);
    active.add(path);
    let low = index;
    for (const target of graph.get(path)?.keys() ?? []) {
      const seen = indices.get(target);
      if (seen === undefined) low = Math.min(low, visit(target));
      else if (active.has(target)) low = Math.min(low, seen);
    }
    if (low === index) {
      const members = new Set<string>();
      for (;;) {
        const member = stack.pop()!;
        active.delete(member);
        members.add(member);
        if (member === path) break;
      }
      if (members.size > 1) {
        const group = [...members].sort().join(', ');
        for (const source of members) {
          for (const [target, site] of graph.get(source)!) {
            if (members.has(target)) problems.push([site.path, site.line, `api-cycle: ${source} -> ${target} within ${group}`]);
          }
        }
      }
    }
    return low;
  }
  for (const path of graph.keys()) if (!indices.has(path)) visit(path);
}

export function importRules(root: string, paths: string[], policy: Policy) {
  const patterns = Object.entries(policy.modules).map(([pattern, layer]) => ({parts: pattern.split('/'), layer}));
  const observed = new Map<string, Set<string>>();
  const graph: FeatureGraph = new Map();
  const featureNames = new Set<string>();
  for (const path of paths) {
    const owner = feature(path);
    if (owner) featureNames.add(owner);
  }
  const featureRoot = join(root, 'desktop/features');
  if (statSync(featureRoot, {throwIfNoEntry: false})?.isDirectory()) {
    for (const item of readdirSync(featureRoot, {withFileTypes: true})) if (item.isDirectory()) featureNames.add(item.name);
  }
  const names = [...featureNames].map(name => name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  const reserved = names.length ? new RegExp(`(?:^|-)(${names.join('|')})(?:-|$)`) : undefined;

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

  function inspect(file: ts.SourceFile, problems: Problem[]) {
    const path = file.fileName;
    const source = sources.get(path);
    const report = (line: number, message: string) => problems.push([path, line, message]);
    if (!source) return report(1, 'file is outside every module; add it to tooling/lint/imports.json');
    const {name, layer} = source;
    const owner = feature(path);
    const filename = posix.basename(path);
    const test = filename.includes('.test.');
    const neutral = name === 'desktop/ui' || name === 'desktop/app/shared' || path === 'desktop/app/composition/bridge.ts';
    const rendererApi = rendererFeatureApi.test(path);
    const extensionCore = /^desktop\/(?:app|features\/(?:transcript|tiling))\//.test(path);
    const registration = bundledRegistration(file);
    if (extensionCore && /jam/i.test(path)) report(1, 'bundled-extension: keep Jam paths in the extension');
    const slots = new Set<string>();
    const at = (node: ts.Node) => file.getLineAndCharacterOfPosition(node.getStart(file)).line + 1;
    function inspectSyntax(node: ts.Node) {
      if (ts.isModuleDeclaration(node) && (ts.isStringLiteral(node.name) || node.flags & ts.NodeFlags.GlobalAugmentation)) {
        report(at(node), 'api-augmentation: declare explicit contracts instead of augmenting modules or globals');
      }
      if ((extensionCore || neutral) && (ts.isIdentifier(node) || ts.isStringTextContainingNode(node) || ts.isJsxText(node))) {
        const words = node.text.replace(/([A-Z]+)([A-Z][a-z])/g, '$1-$2').replace(/([a-z0-9])([A-Z])/g, '$1-$2')
          .toLowerCase().replace(/[^a-z0-9]+/g, '-');
        const match = neutral && !ts.isJsxText(node) && reserved?.exec(words);
        if (match) report(at(node), `extension-wall: register feature '${match[1]}' outside ${path}`);
        else if (extensionCore && !registration?.has(node) && /(?:^|-)jam/.test(words)) {
          report(at(node), 'bundled-extension: register Jam only in bundledExtensions');
        }
      }
      ts.forEachChild(node, inspectSyntax);
    }
    const interfaces = new Set<string>();
    for (const statement of file.statements) {
      if (!ts.isInterfaceDeclaration(statement)) continue;
      const api = statement.name.text === 'OmguiApi' || statement.name.text === 'AsyncApi';
      if (!ts.isExternalModule(file) || interfaces.has(statement.name.text) || (api && statement.members.length > 0)) {
        report(at(statement), 'api-augmentation: use explicit feature contracts, not global API members or merged interfaces');
      }
      interfaces.add(statement.name.text);
    }
    inspectSyntax(file);
    if (featureBoundary.test(path)) {
      for (const statement of file.statements) {
        if (rendererApi && !rendererDeclaration(statement)) {
          report(at(statement), 'renderer-contract: renderer/api.ts may only declare or import/export types');
        }
        const star = ts.isExportDeclaration(statement) && !statement.exportClause;
        const defaults = ts.isExportAssignment(statement) ||
          (ts.canHaveModifiers(statement) && ts.getModifiers(statement)?.some(m => m.kind === ts.SyntaxKind.DefaultKeyword)) ||
          (ts.isExportDeclaration(statement) && statement.exportClause &&
            (ts.isNamedExports(statement.exportClause) ? statement.exportClause.elements.some(e => e.name.text === 'default') :
              statement.exportClause.name.text === 'default'));
        if (star || defaults) {
          const {line} = file.getLineAndCharacterOfPosition(statement.getStart(file));
          report(line + 1, 'api-named-exports: feature APIs require named exports');
        }
      }
    }
    references(file, (line, specifier, typeOnly, url, node) => {
      let relative = specifier;
      if (url) {
        if (/^(?:[a-z][\w+.\-]*:|\/)/i.test(specifier)) return;
        try {
          relative = decodeURIComponent(specifier.split(/[?#]/, 1)[0]) || posix.basename(path);
        } catch {
          return report(line, `import does not resolve: '${specifier}'`);
        }
      } else if (/^(?:\/|@\/)?(?:desktop\/)?features\//.test(specifier)) {
        const local = specifier.slice(specifier.indexOf('features/'));
        relative = posix.relative(posix.dirname(path), 'desktop/' + local);
      } else if (!/^\.{1,2}(?:\/|$)/.test(specifier)) {
        if (browserLayers.includes(layer) && !typeOnly && !test &&
          (specifier.startsWith('node:') || isBuiltin(specifier) || /^electron(?:\/|$)/.test(specifier))) {
          report(line, `${layer} cannot import runtime package '${specifier}'`);
        }
        return;
      }
      const resolved = resolve(path, relative);
      if (!resolved) return report(line, `import does not resolve: '${specifier}'`);
      const {target, directory} = resolved;
      if ((!target.startsWith('desktop/') && !target.startsWith('tooling/')) || excluded.test(target)) return;
      const other = feature(target);
      const dest = sources.get(target) ?? locate(target);
      if (!dest) {
        if (other && other !== owner) report(line, `feature-api: import a layer api.ts instead of ${target}`);
        else if (!directory) report(line, `import does not resolve: '${specifier}'`);
        return;
      }
      if (rendererApi && other === owner && !sharedFeatureApi.test(target)) {
        report(line, `renderer-contract: renderer/api.ts cannot import ${target}`);
      }
      if (other && rendererFeatureApi.test(target) && name !== composition && !entry.test(path) && importsSlots(node) && !slots.has(other)) {
        slots.add(other);
        if (slots.size > 1) report(line, 'slot-hub: only composition may combine renderer slot contracts');
      }
      if (other && other === owner && sharedFeatureApi.test(path)) {
        report(line, `shared-api-leaf: shared/api.ts must be standalone; cannot import ${target}`);
      }
      if (other && other !== owner) {
        if (owner && !test) {
          let edges = graph.get(owner);
          if (!edges) graph.set(owner, edges = new Map());
          if (!edges.has(other)) edges.set(other, {path, line});
        }
        if (name === 'desktop/app/shared') {
          report(line, `app-shared: app/shared cannot import ${target}`);
        } else if (name === 'desktop/ui') {
          report(line, `ui-no-features: desktop/ui cannot import ${target}`);
        } else if (name.startsWith('desktop/app/') && name !== composition && !entry.test(path)) {
          report(line, `app-composition: only app entry files may import ${target}`);
        } else if (!featureBoundary.test(target) || (target.endsWith('/wiring.ts') && name !== composition && !entry.test(path))) {
          report(line, `feature-api: import ${dest.name}/api instead of ${target}`);
        }
      }
      if (name !== dest.name && dest.name === 'desktop/app/host' && target !== 'desktop/app/host/api.ts') {
        report(line, `app-host-api: ${name} cannot import ${target}`);
      }
      if (name !== dest.name && dest.name === 'desktop/app/renderer' && !(layer === 'web' && entry.test(target))) {
        report(line, `app-renderer: ${name} cannot import ${target}; only web may reuse renderer entries`);
      }
      if (dest.name === composition && name !== composition) {
        if (!entry.test(path) && !test) {
          report(line, `only app entries and tests can import ${composition}`);
        }
        return;
      }
      if (dest.name === 'tooling/driver' && layer !== 'verify') {
        if (!test && !(layer === 'native' && filename === 'test.mjs')) {
          report(line, 'only verification and tests can import tooling/driver');
        }
        return;
      }
      if (!policy.layers[layer].includes(dest.layer) &&
        !(typeOnly && policy.typeOnlyAcross.some(([from, to]) => from === layer && to === dest.layer))) {
        report(line, `${layer} cannot import ${dest.layer}: '${specifier}' (${dest.name})`);
      }
      if (name === dest.name || (name.startsWith('desktop/features/') && dest.name.startsWith(posix.dirname(name) + '/'))) return;
      if (!observed.has(name)) observed.set(name, new Set());
      observed.get(name)!.add(dest.name);
    });
  }
  let remaining = sources.size;
  function check(file: ts.SourceFile, problems: Problem[]) {
    inspect(file, problems);
    if (--remaining) return;
    apiCycles(graph, problems);
  }
  return {sources, check, observed};
}
