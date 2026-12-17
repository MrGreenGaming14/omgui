import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import ts from 'typescript';

export const scriptFile = /\.(?:[cm]?[jt]s|[jt]sx)$/;
export const fixtureFile = /^desktop\/(?:features\/[^/]+\/|(?!features\/))(?:.*\/)?(?:__fixtures__|fixtures)\//;
export const testFilename = /(?:^|[/._-])(?:test|spec)\.(?:[cm]?[jt]s|[jt]sx)$/i;

const runner = /^(?:node:test|vitest|bun:test|@playwright\/test|@jest\/globals|mocha)$/;
const registration = /^(?:test|it|describe|suite)$/;

export function standaloneTest(root: string, path: string) {
  if (fixtureFile.test(path)) return false;
  if (testFilename.test(path)) return true;
  if (!scriptFile.test(path)) return false;
  return registersTests(path, readFileSync(join(root, path), 'utf8'));
}

interface TestInventory {
  invalid: Set<string>;
  manual: {path: string; reason: string}[];
}

export function registersTests(path: string, text: string, inventory?: TestInventory) {
  if (!/(?:node:test|vitest|bun:test|@playwright\/test|@jest\/globals|mocha)/.test(text)) return false;
  const file = ts.createSourceFile(path, text, ts.ScriptTarget.Latest);
  type Role = 'test' | 'namespace' | 'context' | 'excluded' | 'options' | 'other' | 'otherNamespace' | undefined;
  const bindings = new Map<string, Role>();
  const scopes = [bindings];
  function lookup(name: string) {
    for (let i = scopes.length - 1; i >= 0; i--) {
      if (scopes[i].has(name)) return scopes[i].get(name);
    }
  }
  for (const node of file.statements) {
    if (ts.isImportDeclaration(node) && ts.isStringLiteral(node.moduleSpecifier) && runner.test(node.moduleSpecifier.text)) {
      const clause = node.importClause;
      if (!clause || clause.isTypeOnly) continue;
      const native = node.moduleSpecifier.text === 'node:test';
      if (clause.name) bindings.set(clause.name.text, native ? 'test' : 'other');
      const names = clause.namedBindings;
      if (names && ts.isNamespaceImport(names)) bindings.set(names.name.text, native ? 'namespace' : 'otherNamespace');
      else for (const element of names?.elements ?? []) {
        const name = element.propertyName?.text ?? element.name.text;
        if (!element.isTypeOnly && (registration.test(name) || name === 'default')) bindings.set(element.name.text, native ? 'test' : 'other');
      }
    } else if (ts.isVariableStatement(node)) {
      for (const {name, initializer} of node.declarationList.declarations) {
        if (inventory && ts.isIdentifier(name) && initializer && ts.isObjectLiteralExpression(initializer)) {
          if (name.text === 'manualTests' && node.modifiers?.some(m => m.kind === ts.SyntaxKind.ExportKeyword)) {
            for (const entry of initializer.properties) {
              if (!ts.isPropertyAssignment(entry) || !ts.isIdentifier(entry.name) ||
                  !ts.isStringLiteral(entry.initializer) || !entry.initializer.text.trim()) {
                inventory.invalid.add(path);
              } else {
                inventory.manual.push({path: `${path}::${entry.name.text}`, reason: `Manual: ${entry.initializer.text.trim()}`});
              }
            }
          }
        }
      }
    }
  }
  function property(base: Role, name: string): Role {
    if (base === 'context' && name === 'test') return 'test';
    if ((base === 'test' || base === 'context') && (name === 'skip' || name === 'todo')) return 'excluded';
    if (registration.test(name) || name === 'default') {
      if (base === 'namespace' || base === 'test') return 'test';
      if (base === 'otherNamespace' || base === 'other') return 'other';
    }
    if ((base === 'test' || base === 'other') && /^(?:only|skip|todo|each|concurrent)$/.test(name)) return base;
  }
  function role(node?: ts.Expression): Role {
    if (!node) return;
    if (ts.isIdentifier(node)) return lookup(node.text);
    if (ts.isParenthesizedExpression(node) || ts.isAwaitExpression(node)) return role(node.expression);
    if (ts.isPropertyAccessExpression(node)) return property(role(node.expression), node.name.text);
    if (ts.isElementAccessExpression(node) && ts.isStringLiteralLike(node.argumentExpression)) {
      return property(role(node.expression), node.argumentExpression.text);
    }
    if (ts.isCallExpression(node) && (node.expression.kind === ts.SyntaxKind.ImportKeyword ||
        (ts.isIdentifier(node.expression) && node.expression.text === 'require'))) {
      const name = node.arguments[0];
      if (name && ts.isStringLiteralLike(name) && runner.test(name.text)) return name.text === 'node:test' ? 'test' : 'other';
    }
    if (inventory && excludedOptions(node)) return 'options';
  }
  function bind(name: ts.BindingName, value: Role) {
    if (ts.isIdentifier(name)) scopes[scopes.length - 1].set(name.text, value);
    else if (ts.isObjectBindingPattern(name)) for (const element of name.elements) {
      const key = element.propertyName ?? element.name;
      bind(element.name, ts.isIdentifier(key) || ts.isStringLiteralLike(key) ? property(value, key.text) : undefined);
    }
  }
  let registered = false;
  let excluded = false;
  function exclusion(name: ts.Node): boolean {
    if (ts.isComputedPropertyName(name)) return exclusion(name.expression);
    return (ts.isIdentifier(name) || ts.isStringLiteralLike(name)) && (name.text === 'skip' || name.text === 'todo');
  }
  function excludedOptions(value: ts.Expression): boolean {
    if (ts.isIdentifier(value)) return lookup(value.text) === 'options';
    if (ts.isConditionalExpression(value)) return excludedOptions(value.whenTrue) || excludedOptions(value.whenFalse);
    return ts.isObjectLiteralExpression(value) && value.properties.some(property =>
      ts.isSpreadAssignment(property) ? excludedOptions(property.expression) :
        exclusion(property.name) && (!ts.isPropertyAssignment(property) || property.initializer.kind !== ts.SyntaxKind.FalseKeyword));
  }
  const callbacks = new Set<ts.Node>();
  function visit(node: ts.Node): true | undefined {
    if (ts.isVariableDeclaration(node)) bind(node.name, role(node.initializer));
    if (ts.isCallExpression(node)) {
      const target = role(node.expression);
      if (target === 'test' || target === 'excluded' || target === 'other') {
        registered = true;
        if (!inventory) return true;
        if (target === 'excluded' || (target === 'test' && node.arguments.some(excludedOptions))) {
          excluded = true;
          return true;
        }
        const callback = node.arguments.at(-1);
        if (target === 'test' && callback && (ts.isArrowFunction(callback) || ts.isFunctionExpression(callback))) callbacks.add(callback);
      }
    }
    const fn = ts.isFunctionLike(node);
    if (fn && !inventory) return;
    const scoped = fn || ts.isBlock(node);
    if (scoped) scopes.push(new Map());
    if (fn) node.parameters.forEach((p, i) => bind(p.name, !i && callbacks.has(node) ? 'context' : undefined));
    const done = ts.forEachChild(node, visit);
    if (scoped) scopes.pop();
    return done;
  }
  visit(file);
  if (registered && excluded) inventory?.invalid.add(path);
  return registered;
}
