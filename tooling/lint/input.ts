import ts from 'typescript';
import {references} from './imports.ts';
import type {Problem} from './scan.ts';

const scenario = /^(?:desktop\/features\/[^/]+\/verify|tooling\/driver\/fixtures)\/.+\.(?:[cm]?[jt]s|[jt]sx)$/;
const implementation = /^tooling\/driver\/(?:ui|interactive[^/]*|window)\.mjs$/;
const raw = ['mouseClick', 'insertText', 'sendInputEvent'];
const editing = ['paste', 'pasteAndMatchStyle', 'copy', 'cut', 'selectAll', 'replace', 'delete', 'undo', 'redo', 'replaceMisspelling'];

function unwrap(node: ts.Expression) {
  while (ts.isParenthesizedExpression(node) || ts.isNonNullExpression(node) || ts.isAsExpression(node) ||
    ts.isTypeAssertionExpression(node) || ts.isSatisfiesExpression(node)) node = node.expression;
  return node;
}

function member(node: ts.Node) {
  if (ts.isPropertyAccessExpression(node)) return node.name.text;
  if (ts.isElementAccessExpression(node) && ts.isStringLiteralLike(node.argumentExpression)) return node.argumentExpression.text;
  if (ts.isBindingElement(node)) {
    const key = node.propertyName ?? node.name;
    if (ts.isIdentifier(key) || ts.isStringLiteralLike(key)) return key.text;
    if (ts.isComputedPropertyName(key) && ts.isStringLiteralLike(key.expression)) return key.expression.text;
  }
}

type Role = 'contents' | 'sendCommand' | 'createRequire' | 'require' | undefined;

function checkInput(file: ts.SourceFile, problems: Problem[], include: (specifier: string) => void) {
  const scopes = [new Map<string, Role>()];
  function role(name?: string): Role {
    if (name === 'webContents' || name === 'contents' || name === 'wc') return 'contents';
    if (name === 'sendCommand' || name === 'createRequire') return name;
  }
  function source(expression?: ts.Expression): Role {
    if (!expression) return;
    const node = unwrap(expression);
    if (ts.isIdentifier(node)) {
      for (let i = scopes.length - 1; i >= 0; i--) {
        if (scopes[i].has(node.text)) return scopes[i].get(node.text);
      }
      return role(node.text);
    }
    if (ts.isAwaitExpression(node)) return source(node.expression);
    if (ts.isCallExpression(node)) {
      const callee = unwrap(node.expression);
      if (source(callee) === 'createRequire') return 'require';
      if (ts.isIdentifier(callee) && callee.text === 'ready') return 'contents';
      if ((ts.isPropertyAccessExpression(callee) || ts.isElementAccessExpression(callee)) &&
        member(callee) === 'bind' && source(callee.expression) === 'sendCommand') return 'sendCommand';
    }
    return role(member(node));
  }
  function report(node: ts.Node, name: string) {
    const {line} = file.getLineAndCharacterOfPosition(node.getStart(file));
    problems.push([file.fileName, line + 1, `raw ${name} call; use a synchronized action from tooling/driver/ui.mjs`]);
  }
  function bind(pattern: ts.BindingName, receiver: Role) {
    if (ts.isIdentifier(pattern)) {
      scopes[scopes.length - 1].set(pattern.text, receiver ?? role(pattern.text));
    } else if (ts.isObjectBindingPattern(pattern)) {
      for (const element of pattern.elements) {
        const name = member(element);
        if (name && editing.includes(name) && receiver === 'contents') report(element, name);
        bind(element.name, element.dotDotDotToken ? receiver : role(name));
      }
    }
  }
  function checkCall(node: ts.CallExpression) {
    let callee = unwrap(node.expression);
    let command: ts.Expression | undefined = node.arguments[0];
    if (ts.isPropertyAccessExpression(callee) || ts.isElementAccessExpression(callee)) {
      const method = member(callee);
      if (method === 'call' || method === 'apply' || method === 'bind') {
        callee = unwrap(callee.expression);
        command = node.arguments[1];
        if (method === 'bind' && !command) return;
        if (method === 'apply' && command) {
          const args = unwrap(command);
          command = ts.isArrayLiteralExpression(args) ? args.elements[0] : undefined;
        }
      }
    }
    if (ts.isIdentifier(callee) && raw.includes(callee.text)) report(callee, callee.text);
    const target = source(callee);
    if (command) command = unwrap(command);
    if (target === 'require' && command && ts.isStringLiteralLike(command)) include(command.text);
    if (target !== 'sendCommand') return;
    if (!command || !ts.isStringLiteralLike(command)) report(callee, 'sendCommand');
    else if (command.text.startsWith('Input.')) report(callee, command.text);
  }
  function visit(node: ts.Node) {
    const scoped = ts.isFunctionLike(node) || ts.isBlock(node);
    if (scoped) scopes.push(new Map());
    if (ts.isImportSpecifier(node) && node.propertyName?.text === 'createRequire') bind(node.name, 'createRequire');
    if (ts.isVariableDeclaration(node) || ts.isParameter(node)) {
      const type = node.type && ts.isTypeReferenceNode(node.type) && node.type.typeName;
      const contents = type && (ts.isIdentifier(type) ? type : type.right).text === 'WebContents';
      bind(node.name, contents ? 'contents' : source(node.initializer));
    }
    const name = member(node);
    if (name && raw.includes(name)) report(node, name);
    if (name && editing.includes(name) && (ts.isPropertyAccessExpression(node) || ts.isElementAccessExpression(node)) &&
      source(node.expression) === 'contents') report(node, name);
    if (ts.isCallExpression(node)) checkCall(node);
    ts.forEachChild(node, visit);
    if (scoped) scopes.pop();
  }
  visit(file);
}

export function scenarioSources(paths: string[]) {
  const sources = new Set(paths.filter(path => scenario.test(path)));
  const files = new Set(paths);
  const host = {fileExists: (path: string) => files.has(path), readFile: () => undefined};
  const options = {moduleResolution: ts.ModuleResolutionKind.Bundler, allowJs: true};
  function check(file: ts.SourceFile, problems: Problem[]) {
    function include(specifier: string) {
      if (!specifier.startsWith('.')) return;
      const {resolvedModule} = ts.resolveModuleName(specifier.split(/[?#]/, 1)[0], file.fileName, options, host);
      if (resolvedModule && !implementation.test(resolvedModule.resolvedFileName)) sources.add(resolvedModule.resolvedFileName);
    }
    checkInput(file, problems, include);
    references(file, (_, specifier, typeOnly, url) => {
      if (typeOnly) return;
      if (!url) return include(specifier);
      if (/^(?:[a-z][\w+.\-]*:|\/)/i.test(specifier)) return;
      let relative: string;
      try {
        relative = decodeURIComponent(specifier.split(/[?#]/, 1)[0]);
      } catch (error) {
        if (error instanceof URIError) return;
        throw error;
      }
      include(`./${relative}`);
    });
  }
  return {sources, check};
}
