import ts from 'typescript';
import {fitsUtf8} from '../../../app/shared/validation';
import {MAX_USER_TILE_SOURCE_BYTES} from '../shared/api';

const instrument: ts.TransformerFactory<ts.SourceFile> = context => {
  const f = context.factory;
  const meter = (args: ts.Expression[]) => f.createCallExpression(f.createIdentifier('__tileMeter'), undefined, args);
  function visit(node: ts.Node): ts.Node {
    if (ts.isIdentifier(node) && node.text === '__tileMeter') throw new SyntaxError('Reserved identifier');
    if (ts.isTryStatement(node) || ts.isWithStatement(node) || ts.isAwaitExpression(node) ||
        ts.isCallExpression(node) && ts.isOptionalChain(node) || node.kind === ts.SyntaxKind.AsyncKeyword ||
        node.kind === ts.SyntaxKind.AwaitKeyword || node.kind === ts.SyntaxKind.ImportKeyword) {
      throw new SyntaxError('Unsupported control flow');
    }
    const loop = ts.isIterationStatement(node, false);
    const entry = loop ? node.statement : ts.isFunctionLike(node) && 'body' in node ? node.body : undefined;
    const result = ts.visitEachChild(node, child => {
      const next = visit(child);
      if (child !== entry) return next;
      const body = ts.isBlock(next) ? next.statements : [ts.isStatement(next) ? next : f.createReturnStatement(next as ts.Expression)];
      return f.createBlock([f.createExpressionStatement(meter([])), ...body], true);
    }, context);
    if (ts.isNewExpression(result) || ts.isCallExpression(result) || ts.isTemplateExpression(result) ||
        ts.isBinaryExpression(result) && (result.operatorToken.kind === ts.SyntaxKind.PlusToken ||
          result.operatorToken.kind === ts.SyntaxKind.PlusEqualsToken)) return meter([result]);
    return result;
  }
  return file => ts.visitEachChild(file, visit, context);
};

export function transform(source: string, api = 2) {
  if (api !== 2) throw new SyntaxError('Unsupported tile API ' + api);
  if (!source.trim() || !fitsUtf8(source, MAX_USER_TILE_SOURCE_BYTES)) throw new SyntaxError('Invalid source size');
  const {outputText, diagnostics} = ts.transpileModule(source, {
    compilerOptions: {target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext, removeComments: true},
    reportDiagnostics: true,
  });
  if (diagnostics?.length) throw new SyntaxError(ts.flattenDiagnosticMessageText(diagnostics[0].messageText, '\n'));
  const file = ts.createSourceFile('tile.js', outputText, ts.ScriptTarget.ES2022, false, ts.ScriptKind.JS);
  if (ts.isExternalModule(file)) throw new SyntaxError('Expected a tile script, not a module');
  const tree = ts.transform(file, [instrument]);
  try {
    return ts.createPrinter().printFile(tree.transformed[0]) +
      '\n;({init:typeof init==="function"&&init,update:typeof update==="function"&&update,view:typeof view==="function"&&view,' +
      'subscriptions:typeof subscriptions==="undefined"?undefined:subscriptions})';
  } finally {
    tree.dispose();
  }
}
