import {posix} from 'node:path';
import ts from 'typescript';

const inputName = 'verificationInputs';
const readers = /^(?:(?:access|copyFile|cp|lstat|open|opendir|readFile|readdir|readlink|realpath|stat)(?:Sync)?|existsSync|createReadStream)$/;
const directories = /^(?:opendir|readdir)(?:Sync)?$/;
const filesystem = /^(?:node:)?fs(?:\/promises)?$/;
const paths = /^(?:node:)?path(?:\/posix)?$/;
const urls = /^(?:node:)?url$/;
const loader = /^(?:node:)?module$/;

function nameOf(node: ts.Expression): string | undefined {
  if (ts.isIdentifier(node) || ts.isStringLiteralLike(node)) return node.text;
  return undefined;
}

function memberOf(node: ts.Expression, name: string): ts.Expression | undefined {
  if (ts.isPropertyAccessExpression(node) && node.name.text === name) return node.expression;
  if (ts.isElementAccessExpression(node) && ts.isStringLiteralLike(node.argumentExpression) && node.argumentExpression.text === name) return node.expression;
  return undefined;
}

function meta(node: ts.Expression, name: string) {
  const base = memberOf(node, name);
  return base && ts.isMetaProperty(base) && base.keywordToken === ts.SyntaxKind.ImportKeyword;
}

function relative(path: string) {
  return !!path && !/^(?:\/|[a-z]:)/i.test(path) && !path.includes('\\') && !path.includes('\0');
}

export function declaredInputs(file: ts.SourceFile, add: (path: string) => void) {
  const seen = new Set<string>();
  let declared = false;
  function invalid(): never {
    throw new Error(`${file.fileName}: export const ${inputName} must be a literal array of unique repo-relative paths (directories end in /)`);
  }
  for (const node of file.statements) {
    if (ts.isExportDeclaration(node) && node.exportClause) {
      const exports = ts.isNamedExports(node.exportClause) ? node.exportClause.elements : [node.exportClause];
      if (exports.some(entry => entry.name.text === inputName)) invalid();
    }
    if (!ts.isVariableStatement(node) || !node.modifiers?.some(modifier => modifier.kind === ts.SyntaxKind.ExportKeyword)) continue;
    for (const {name, initializer} of node.declarationList.declarations) {
      if (!ts.isIdentifier(name) || name.text !== inputName) continue;
      const array = initializer && ts.isAsExpression(initializer) ? initializer.expression : initializer;
      if (declared || !(node.declarationList.flags & ts.NodeFlags.Const) || !array || !ts.isArrayLiteralExpression(array)) invalid();
      declared = true;
      for (const entry of array.elements) {
        if (!ts.isStringLiteralLike(entry)) invalid();
        const path = entry.text;
        if (!relative(path) || /[*?\[\]]/.test(path) || path.replace(/\/$/, '').split('/').some(part => !part || part === '.' || part === '..') || seen.has(path)) invalid();
        seen.add(path);
        add(path);
      }
    }
  }
}

export function literalInputs(file: ts.SourceFile, cwd: string[], add: (path: string, directory?: boolean) => void,
  localRequire: (specifier: string) => void) {
  if (!/(?:fs(?:\/promises)?|module)['"`]/.test(file.text)) return;
  const from = file.fileName;
  const modules = new Map<string, string>();
  const imports = new Map<string, [string, string]>();
  const constants = new Map<string, ts.Expression>();
  const resolving = new Set<string>();
  function requireModule(node: ts.Expression) {
    if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === 'require' &&
      node.arguments[0] && ts.isStringLiteralLike(node.arguments[0])) return node.arguments[0].text;
    return undefined;
  }
  function bind(module: string, local: string, name: string) {
    if (filesystem.test(module) && name === 'promises') modules.set(local, 'node:fs/promises');
    else imports.set(local, [module, name]);
  }
  for (const node of file.statements) {
    if (ts.isImportDeclaration(node) && ts.isStringLiteral(node.moduleSpecifier)) {
      const module = node.moduleSpecifier.text;
      const clause = node.importClause;
      if (!clause || clause.isTypeOnly) continue;
      if (clause.name) modules.set(clause.name.text, module);
      const bindings = clause.namedBindings;
      if (bindings && ts.isNamespaceImport(bindings)) modules.set(bindings.name.text, module);
      else for (const {name, propertyName, isTypeOnly} of bindings?.elements ?? []) {
        if (!isTypeOnly) bind(module, name.text, propertyName?.text ?? name.text);
      }
    } else if (ts.isVariableStatement(node) && node.declarationList.flags & ts.NodeFlags.Const) {
      for (const {name, initializer} of node.declarationList.declarations) {
        if (!initializer) continue;
        const module = requireModule(initializer);
        if (ts.isIdentifier(name)) {
          if (module) modules.set(name.text, module);
          else constants.set(name.text, initializer);
        } else if (module && ts.isObjectBindingPattern(name)) {
          for (const {name: local, propertyName} of name.elements) {
            const imported = propertyName ?? local;
            if (ts.isIdentifier(local) && (ts.isIdentifier(imported) || ts.isStringLiteral(imported))) bind(module, local.text, imported.text);
          }
        }
      }
    }
  }

  function moduleName(node: ts.Expression): string | undefined {
    if (ts.isIdentifier(node)) return modules.get(node.text);
    if (ts.isCallExpression(node)) return requireModule(node);
    const owner = memberOf(node, 'promises');
    if (owner) {
      const module = moduleName(owner);
      if (module && filesystem.test(module)) return 'node:fs/promises';
    }
    return undefined;
  }

  function operation(node: ts.Expression, module: RegExp): string | undefined {
    if (ts.isIdentifier(node)) {
      const imported = imports.get(node.text);
      if (imported && module.test(imported[0])) return imported[1];
    } else if (ts.isPropertyAccessExpression(node) || ts.isElementAccessExpression(node)) {
      const owner = moduleName(node.expression);
      const name = nameOf(ts.isPropertyAccessExpression(node) ? node.name : node.argumentExpression);
      if (owner && module.test(owner)) return name;
    }
    return undefined;
  }

  function anchors(node: ts.Expression): string[] | undefined {
    if (ts.isStringLiteralLike(node) && relative(node.text)) return cwd.map(dir => posix.join(dir, node.text));
    if (meta(node, 'dirname') || (ts.isIdentifier(node) && node.text === '__dirname')) return [posix.dirname(from)];
    if (meta(node, 'filename') || (ts.isIdentifier(node) && node.text === '__filename')) return [from];
    if (ts.isIdentifier(node)) {
      const name = node.text;
      const initializer = constants.get(name);
      if (!initializer || resolving.has(name)) return undefined;
      resolving.add(name);
      const result = anchors(initializer);
      resolving.delete(name);
      return result;
    }
    if (!ts.isCallExpression(node)) return undefined;
    const {expression, arguments: args} = node;
    const first = args[0];
    if (first && operation(expression, urls) === 'fileURLToPath' && meta(first, 'url')) return [from];
    const fn = operation(expression, paths);
    if (first && fn === 'dirname') return anchors(first)?.map(path => posix.dirname(path));
    if (fn !== 'join' && fn !== 'resolve') return undefined;
    const offset = args.findIndex(arg => !ts.isStringLiteralLike(arg));
    const base = offset === 0 ? anchors(first) : offset === -1 ? cwd : undefined;
    if (!base) return undefined;
    const tail: string[] = [];
    for (let i = offset === 0 ? 1 : 0; i < args.length; i++) {
      const arg = args[i];
      if (!ts.isStringLiteralLike(arg) || (arg.text && !relative(arg.text))) return undefined;
      tail.push(arg.text);
    }
    return base.map(dir => posix.join(dir, ...tail));
  }

  function visit(node: ts.Node) {
    if (ts.isCallExpression(node)) {
      const {expression, arguments: [input]} = node;
      if (input) {
        const reader = operation(expression, filesystem);
        if (reader && readers.test(reader)) {
          for (const path of anchors(input) ?? []) add(path, directories.test(reader));
        } else if (ts.isCallExpression(expression) && operation(expression.expression, loader) === 'createRequire' &&
          expression.arguments[0] && meta(expression.arguments[0], 'url') && ts.isStringLiteralLike(input)) {
          localRequire(input.text);
        }
      }
    }
    ts.forEachChild(node, visit);
  }
  visit(file);
}
