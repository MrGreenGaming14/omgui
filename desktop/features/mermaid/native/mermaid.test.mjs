import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
import {test} from 'node:test';

const {renderMermaidPreview} = createRequire(import.meta.url)('../../../native/omgui_app.node');
const small = 'flowchart LR\n  A[Start] --> B[Finish]';

async function assertPreview(source, labels) {
  const {status, svg} = await renderMermaidPreview(source);
  assert.equal(status, 'ready');
  assert.match(svg, /^<svg\b[^>]*\bviewBox="[^"]+"/);
  assert.match(svg, /<\/svg>$/);
  for (const label of labels) assert.ok(svg.includes(label), `Missing diagram label: ${label}`);
}

test('renders small and branching flowcharts through the native binding', async () => {
  await assertPreview(small, ['Start', 'Finish']);
  await assertPreview(`flowchart TD
    A[Request] --> B{Approved?}
    B -->|Yes| C[Build]
    B -->|No| D[Decline]
    C --> E[Notify]
    D --> E`, ['Request', 'Approved?', 'Yes', 'No', 'Build', 'Decline', 'Notify']);
});

test('rejects malformed, unsupported, and empty charts without returning SVG', async () => {
  const repeatedBoundary = `C4Context
System_Boundary(example, "First") {
    Person(first, "First person")
}
System_Boundary(example, "Second") {
    Person(second, "Second person")
}`;
  for (const source of ['flowchart LR\n--> B', 'not a Mermaid diagram', 'flowchart LR', repeatedBoundary]) {
    assert.deepEqual(await renderMermaidPreview(source), {status: 'invalid'});
  }
});

test('applies the 8 KiB limit to UTF-8 bytes, not JavaScript string length', async () => {
  const comments = `${small}${`\n%%${'é'.repeat(200)}`.repeat(20)}\n%%`;
  const atLimit = comments + 'x'.repeat(8192 - Buffer.byteLength(comments, 'utf8'));
  await assertPreview(atLimit, ['Start', 'Finish']);
  assert.deepEqual(await renderMermaidPreview(`${atLimit}é`), {status: 'too-large'});
});

test('bounds lines, group expansion, graph items, and generated geometry', async () => {
  const grouped = Array.from({length: 18}, (_, i) => `N${i}`).join(' & ');
  const chain = count => `flowchart LR\n${Array.from({length: count}, (_, i) => `N${i} --> N${i + 1}`).join('\n')}`;
  const oversized = [
    small + '\n%%'.repeat(99),
    `${small}\n%%${'é'.repeat(256)}`,
    `flowchart LR\n${grouped} --> B`,
    chain(65),
    'block-beta\ncolumns 129\nA',
    chain(60),
  ];
  for (const source of oversized) {
    assert.deepEqual(await renderMermaidPreview(source), {status: 'too-large'});
  }
});
