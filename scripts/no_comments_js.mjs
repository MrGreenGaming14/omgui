import {readFileSync} from 'node:fs';
import {createRequire} from 'node:module';
import {extname} from 'node:path';
import {fileURLToPath} from 'node:url';

const desktop = fileURLToPath(new URL('../desktop/package.json', import.meta.url));
const ts = createRequire(desktop)('typescript');
const kinds = {
  '.tsx': ts.ScriptKind.TSX, '.jsx': ts.ScriptKind.JSX, '.ts': ts.ScriptKind.TS, '.mts': ts.ScriptKind.TS,
  '.cts': ts.ScriptKind.TS, '.js': ts.ScriptKind.JS, '.mjs': ts.ScriptKind.JS, '.cjs': ts.ScriptKind.JS,
  '.html': ts.ScriptKind.JS,
};
const jsDoc = kind => kind >= ts.SyntaxKind.FirstJSDocNode && kind <= ts.SyntaxKind.LastJSDocNode;

const found = [];
for (const {path, text, line} of JSON.parse(readFileSync(0, 'utf8'))) {
  const sf = ts.createSourceFile(path, text, ts.ScriptTarget.Latest, true, kinds[extname(path)]);
  const ranges = new Map();
  const jsxText = [];
  const add = list => { for (const r of list ?? []) ranges.set(r.pos, r.end); };
  const visit = node => {
    if (ts.isJsxText(node)) return jsxText.push([node.pos, node.end]);
    if (jsDoc(node.kind)) return;
    const children = node.getChildren(sf);
    if (children.length) return children.forEach(visit);
    add(ts.getLeadingCommentRanges(text, node.pos));
    add(ts.getTrailingCommentRanges(text, node.end));
  };
  visit(sf);
  const inText = pos => jsxText.some(([a, b]) => pos >= a && pos < b);
  for (const [pos, end] of [...ranges].filter(([pos]) => !inText(pos)).sort((a, b) => a[0] - b[0])) {
    found.push([path, line + sf.getLineAndCharacterOfPosition(pos).line + 1, text.slice(pos, end)]);
  }
}
process.stdout.write(JSON.stringify(found));
