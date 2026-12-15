import {readFileSync} from 'node:fs';
import {builtinModules, createRequire} from 'node:module';
import {fileURLToPath} from 'node:url';

const desktop = fileURLToPath(new URL('../desktop/package.json', import.meta.url));
const ts = createRequire(desktop)('typescript');
const edges = [];
const allTypeOnly = elements => elements.length > 0 && elements.every(element => element.isTypeOnly);
const named = (node, name) => node && ts.isIdentifier(node) && node.text === name;
const metaURL = node => node && ts.isPropertyAccessExpression(node) && node.name.text === 'url' &&
  ts.isMetaProperty(node.expression) && node.expression.keywordToken === ts.SyntaxKind.ImportKeyword &&
  node.expression.name.text === 'meta';

for (const [path, text] of JSON.parse(readFileSync(0, 'utf8'))) {
  const source = ts.createSourceFile(path, text, ts.ScriptTarget.Latest);
  const add = (node, specifier, typeOnly = false, url = false) => {
    if (specifier && ts.isStringLiteralLike(specifier)) {
      const {line} = source.getLineAndCharacterOfPosition(node.getStart(source));
      edges.push([path, line + 1, specifier.text, typeOnly, url]);
    }
  };
  const visit = node => {
    if (ts.isImportDeclaration(node)) {
      const clause = node.importClause;
      const bindings = clause?.namedBindings;
      add(node, node.moduleSpecifier, Boolean(clause?.isTypeOnly ||
        (bindings && !clause.name && ts.isNamedImports(bindings) && allTypeOnly(bindings.elements))));
    } else if (ts.isExportDeclaration(node)) {
      const clause = node.exportClause;
      add(node, node.moduleSpecifier, Boolean(node.isTypeOnly ||
        (clause && ts.isNamedExports(clause) && allTypeOnly(clause.elements))));
    } else if (ts.isImportEqualsDeclaration(node) && ts.isExternalModuleReference(node.moduleReference)) {
      add(node, node.moduleReference.expression, node.isTypeOnly);
    } else if (ts.isImportTypeNode(node) && ts.isLiteralTypeNode(node.argument)) {
      add(node, node.argument.literal, true);
    } else if (ts.isCallExpression(node)) {
      const {expression, arguments: [target, base]} = node;
      if (expression.kind === ts.SyntaxKind.ImportKeyword || named(expression, 'require') ||
        (named(expression, 'tsImport') && metaURL(base))) add(node, target);
    } else if (ts.isNewExpression(node) && named(node.expression, 'URL') && metaURL(node.arguments?.[1])) {
      add(node, node.arguments[0], false, true);
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
}
process.stdout.write(JSON.stringify({builtinModules, edges}));
