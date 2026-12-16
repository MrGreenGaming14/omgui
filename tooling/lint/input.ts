import ts from 'typescript';
import {references} from './imports.ts';
import type {Problem} from './scan.ts';

const scenario = /^(?:desktop\/features\/[^/]+\/verify|tooling\/driver\/fixtures)\/.+\.(?:[cm]?[jt]s|[jt]sx)$/;
const implementation = /^tooling\/driver\/(?:ui|interactive[^/]*|window)\.mjs$/;
const raw = ['mouseClick', 'insertText', 'sendInputEvent'];
const editing = ['paste', 'copy', 'cut', 'selectAll', 'replace'];

function member(node: ts.Node) {
  if (ts.isPropertyAccessExpression(node)) return node.name.text;
  if (ts.isElementAccessExpression(node) && ts.isStringLiteralLike(node.argumentExpression)) return node.argumentExpression.text;
  if (ts.isBindingElement(node)) {
    const key = node.propertyName ?? node.name;
    if (ts.isIdentifier(key) || ts.isStringLiteralLike(key)) return key.text;
    if (ts.isComputedPropertyName(key) && ts.isStringLiteralLike(key.expression)) return key.expression.text;
  }
}

function checkInput(file: ts.SourceFile, problems: Problem[]) {
  function report(node: ts.Node, name: string) {
    const {line} = file.getLineAndCharacterOfPosition(node.getStart(file));
    problems.push([file.fileName, line + 1, `raw ${name} call; use a synchronized action from tooling/driver/ui.mjs`]);
  }
  function visit(node: ts.Node) {
    const name = member(node);
    if (name && raw.includes(name)) report(node, name);
    if (ts.isCallExpression(node)) {
      let callee: ts.Expression = node.expression;
      while (ts.isParenthesizedExpression(callee) || ts.isNonNullExpression(callee)) callee = callee.expression;
      if (ts.isIdentifier(callee) && raw.includes(callee.text)) report(callee, callee.text);
      const method = member(callee);
      const [command] = node.arguments;
      if (method && editing.includes(method) && (method !== 'replace' || node.arguments.length === 1)) report(callee, method);
      if (method === 'sendCommand' && command && ts.isStringLiteralLike(command) && command.text.startsWith('Input.')) {
        report(callee, command.text);
      }
    }
    ts.forEachChild(node, visit);
  }
  visit(file);
}

export function scenarioSources(paths: string[]) {
  const sources = new Set(paths.filter(path => scenario.test(path)));
  const files = new Set(paths);
  const host = {fileExists: (path: string) => files.has(path), readFile: () => undefined};
  const options = {moduleResolution: ts.ModuleResolutionKind.Bundler, allowJs: true};
  function check(file: ts.SourceFile, problems: Problem[]) {
    checkInput(file, problems);
    references(file, (_, specifier, typeOnly) => {
      if (typeOnly || !specifier.startsWith('.')) return;
      const {resolvedModule} = ts.resolveModuleName(specifier.split(/[?#]/, 1)[0], file.fileName, options, host);
      if (resolvedModule && !implementation.test(resolvedModule.resolvedFileName)) sources.add(resolvedModule.resolvedFileName);
    });
  }
  return {sources, check};
}
