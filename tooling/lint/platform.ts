import ts from 'typescript';
import type {Problem} from './scan.ts';
import {member, unwrap} from './syntax.ts';

const product = /^desktop\/(?:(?:app|ui|features\/[^/]+\/(?:host|shared|renderer))\/.+\.(?:[cm]?[jt]s|[jt]sx)|addon\/[^/]+\.(?:mjs|ts))$/;
const exempt = /\/(?:platform\.(?:ts|mjs)|(?:[^/]+\.)?test\.[^/]+)$/;

export function platformSource(path: string) {
  return product.test(path) && !exempt.test(path);
}

export function checkPlatform(file: ts.SourceFile, problems: Problem[]) {
  const receivers = new Set(['process', 'os']);
  function report(node: ts.Node) {
    const line = file.getLineAndCharacterOfPosition(node.getStart(file)).line + 1;
    problems.push([file.fileName, line, 'platform: move platform selection into platform.ts or platform.mjs']);
  }
  for (const statement of file.statements) {
    if (!ts.isImportDeclaration(statement) || !ts.isStringLiteral(statement.moduleSpecifier) ||
      !/^(?:node:)?(?:process|os)$/.test(statement.moduleSpecifier.text)) continue;
    const clause = statement.importClause;
    if (clause?.name) receivers.add(clause.name.text);
    const bindings = clause?.namedBindings;
    if (!bindings) continue;
    if (ts.isNamespaceImport(bindings)) receivers.add(bindings.name.text);
    else for (const specifier of bindings.elements) {
      if ((specifier.propertyName ?? specifier.name).text === 'platform') report(specifier);
    }
  }
  function platformReceiver(expression: ts.Expression) {
    const receiver = unwrap(expression);
    if (ts.isCallExpression(receiver) && ts.isIdentifier(receiver.expression) && receiver.expression.text === 'require') {
      const [module] = receiver.arguments;
      return module && ts.isStringLiteralLike(module) && /^(?:node:)?(?:process|os)$/.test(module.text);
    }
    return ts.isIdentifier(receiver) ? receivers.has(receiver.text) : member(receiver) === 'process';
  }
  function visit(node: ts.Node) {
    if ((ts.isIdentifier(node) || ts.isStringLiteralLike(node)) && /^(?:win32|posix|darwin|linux)$/.test(node.text)) report(node);
    if ((ts.isPropertyAccessExpression(node) || ts.isElementAccessExpression(node)) &&
      member(node) === 'platform' && platformReceiver(node.expression)) report(node);
    if (ts.isVariableDeclaration(node) && ts.isObjectBindingPattern(node.name) && node.initializer && platformReceiver(node.initializer)) {
      for (const element of node.name.elements) if (member(element) === 'platform') report(element);
    }
    ts.forEachChild(node, visit);
  }
  visit(file);
}
