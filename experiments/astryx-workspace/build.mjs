import {createHash} from 'node:crypto';
import {mkdir, writeFile} from 'node:fs/promises';
import {resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {build} from 'esbuild';

const output = process.argv[2];
if (!output) throw new Error('Usage: node experiments/astryx-workspace/build.mjs <output-directory>');
const {outputFiles} = await build({
  entryPoints: [fileURLToPath(new URL('workspace.jsx', import.meta.url))],
  outdir: resolve(output), bundle: true, write: false, minify: true, jsx: 'automatic',
  define: {'process.env.NODE_ENV': '"production"'},
  loader: {'.woff2': 'dataurl', '.woff': 'dataurl', '.ttf': 'dataurl'},
});
const source = extension => outputFiles.find(file => file.path.endsWith(extension)).text;
const script = source('.js').replaceAll(/<\/script/gi, '<\\/script');
const digest = createHash('sha256').update(script).digest('base64');
const policy = `default-src 'none'; script-src 'sha256-${digest}'; style-src 'unsafe-inline'; font-src data:; ` +
  "img-src data: blob:; connect-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";
const layout = `
html, body, #workspace, #workspace > * { height: 100%; margin: 0; }
.titlebar .navigation-toggle { display: none; }
.window { height: 100%; overflow: hidden; background: var(--color-background-body); }
.titlebar { flex: none; border-block-end: thin solid var(--color-border); }
.workbench { flex: 1 1 auto; min-height: 0; position: relative; width: 100%; }
.sidebar { flex: 0 0 17rem; min-width: 0; overflow: auto;
  background: var(--color-background-muted); border-inline-end: thin solid var(--color-border); }
.main-column { flex: 1 1 auto; min-width: 0; min-height: 0; background: var(--color-background-surface); }
.session-title, .composer { flex: none; }
.session-title { border-block-end: thin solid var(--color-border); }
.transcript { flex: 1 1 auto; min-height: 0; overflow: auto; overscroll-behavior: contain; }
.transcript > * { flex-shrink: 0; }
.message p, .side-answer p { white-space: pre-wrap; overflow-wrap: anywhere; }
.user { align-self: end; max-width: 85%; border-radius: var(--radius-inner); background: var(--color-background-muted); }
.composer { max-width: 48rem; width: 100%; align-self: center; }
.inspector { flex: 0 0 18rem; overflow: auto; min-width: 0;
  background: var(--color-background-surface); border-inline-start: thin solid var(--color-border); }
.inspector[hidden] { display: none; }
@media (max-width: 60rem) {
  .titlebar .navigation-toggle { display: inline-flex; }
  .titlebar .local-workspace { display: none; }
  .sidebar { display: none; position: absolute; inset-inline-start: 0; inset-block: 0; width: min(17rem, 100%); z-index: 2; }
  .sidebar.is-open { display: flex; }
  .inspector { position: absolute; inset-inline-end: 0; inset-block: 0; width: min(18rem, 100%); z-index: 1; }
}
`;
const html = `<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="${policy}">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Oh My GUI · Astryx workspace spike</title><style>${source('.css')}${layout}</style></head>
<body><section id="workspace"></section><script>${script}</script></body></html>`;
await mkdir(output, {recursive: true});
await writeFile(resolve(output, 'workspace.html'), html);
