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
  const functions = new Set<string>();
  const namespaces = new Set<string>();
  const options = new Set<string>();
  function load(node: ts.Expression | undefined): boolean {
    if (!node) return false;
    if (ts.isAwaitExpression(node)) return load(node.expression);
    return ts.isCallExpression(node) && (node.expression.kind === ts.SyntaxKind.ImportKeyword ||
      (ts.isIdentifier(node.expression) && node.expression.text === 'require')) &&
      !!node.arguments[0] && ts.isStringLiteralLike(node.arguments[0]) && runner.test(node.arguments[0].text);
  }
  for (const node of file.statements) {
    if (ts.isImportDeclaration(node) && ts.isStringLiteral(node.moduleSpecifier) && runner.test(node.moduleSpecifier.text)) {
      const clause = node.importClause;
      if (!clause || clause.isTypeOnly) continue;
      if (clause.name) functions.add(clause.name.text);
      const bindings = clause.namedBindings;
      if (bindings && ts.isNamespaceImport(bindings)) namespaces.add(bindings.name.text);
      else for (const element of bindings?.elements ?? []) {
        if (!element.isTypeOnly && registration.test(element.propertyName?.text ?? element.name.text)) functions.add(element.name.text);
      }
    } else if (ts.isVariableStatement(node)) {
      for (const {name, initializer} of node.declarationList.declarations) {
        if (inventory && ts.isIdentifier(name) && initializer && ts.isObjectLiteralExpression(initializer)) {
          if (excludedOptions(initializer)) options.add(name.text);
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
        if (!load(initializer)) continue;
        if (ts.isIdentifier(name)) functions.add(name.text);
        else if (ts.isObjectBindingPattern(name)) for (const binding of name.elements) {
          const imported = binding.propertyName ?? binding.name;
          if (ts.isIdentifier(binding.name) && (ts.isIdentifier(imported) || ts.isStringLiteral(imported)) && registration.test(imported.text)) functions.add(binding.name.text);
        }
      }
    }
  }
  function registers(expression: ts.Expression): boolean {
    if (ts.isIdentifier(expression)) return functions.has(expression.text);
    if (ts.isElementAccessExpression(expression) && exclusion(expression.argumentExpression)) return registers(expression.expression);
    if (ts.isPropertyAccessExpression(expression)) {
      const base = expression.expression;
      return (registration.test(expression.name.text) && (load(base) || (ts.isIdentifier(base) && (namespaces.has(base.text) || functions.has(base.text))))) ||
        (/^(?:only|skip|todo|each|concurrent)$/.test(expression.name.text) && registers(base));
    }
    return load(expression);
  }
  let registered = false;
  let excluded = false;
  function exclusion(name: ts.Node): boolean {
    if (ts.isComputedPropertyName(name)) return exclusion(name.expression);
    return (ts.isIdentifier(name) || ts.isStringLiteralLike(name)) && (name.text === 'skip' || name.text === 'todo');
  }
  function excludedOptions(value: ts.Expression): boolean {
    if (ts.isIdentifier(value)) return options.has(value.text);
    if (ts.isConditionalExpression(value)) return excludedOptions(value.whenTrue) || excludedOptions(value.whenFalse);
    return ts.isObjectLiteralExpression(value) && value.properties.some(property =>
      ts.isSpreadAssignment(property) ? excludedOptions(property.expression) :
        exclusion(property.name) && (!ts.isPropertyAssignment(property) || property.initializer.kind !== ts.SyntaxKind.FalseKeyword));
  }
  function visit(node: ts.Node): true | undefined {
    if (ts.isCallExpression(node)) {
      const call = node.expression;
      if (registers(call)) {
        registered = true;
        if (!inventory) return true;
        excluded ||= node.arguments.some(excludedOptions);
      }
      if (inventory && (ts.isPropertyAccessExpression(call) && exclusion(call.name) ||
          ts.isElementAccessExpression(call) && exclusion(call.argumentExpression))) excluded = true;
    }
    if (registered && excluded) return true;
    if (inventory || !ts.isFunctionLike(node)) return ts.forEachChild(node, visit);
  }
  visit(file);
  if (registered && excluded) inventory?.invalid.add(path);
  return registered;
}
