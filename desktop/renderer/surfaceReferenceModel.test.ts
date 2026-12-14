import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {Transcript, TranscriptActivity} from '../shared/api';
import {canonicalWebUrl, turnSurfaceReferences} from './surfaceReferenceModel';

type Message = Transcript['messages'][number];

function userRow(id: string, text = 'hello'): Message {
  return {id, role: 'user', text};
}

function assistantRow(id: string, text = 'Done.'): Message {
  return {id, role: 'assistant', text};
}

function toolRow(
  id: string,
  header: string,
  input: unknown,
  result?: unknown,
  status: TranscriptActivity['status'] = 'done',
): Message {
  const sections = [header];
  if (input !== undefined) {
    sections.push(`Input:\n${typeof input === 'string' ? input : JSON.stringify(input)}`);
  }
  if (result !== undefined) {
    sections.push(`Result:\n${typeof result === 'string' ? result : JSON.stringify(result)}`);
  }
  return {
    id,
    role: 'tool',
    text: sections.join('\n\n'),
    activity: {kind: 'tool', label: header, status, durationMs: null},
  };
}

test('canonicalWebUrl accepts http(s) without credentials and strips fragments', () => {
  assert.equal(canonicalWebUrl('https://Example.COM/docs#intro'), 'https://example.com/docs');
  assert.equal(canonicalWebUrl('http://localhost:8080/app?x=1#top'), 'http://localhost:8080/app?x=1');
  assert.equal(canonicalWebUrl('https://user:pass@example.com/'), undefined);
  assert.equal(canonicalWebUrl('https://user@example.com/'), undefined);
  assert.equal(canonicalWebUrl('ftp://example.com/file'), undefined);
  assert.equal(canonicalWebUrl('file:///etc/passwd'), undefined);
  assert.equal(canonicalWebUrl('javascript:alert(1)'), undefined);
  assert.equal(canonicalWebUrl('not a url'), undefined);
  // The host opens scheme-less addresses the way normalize_url does.
  assert.equal(canonicalWebUrl('example.com/docs'), 'https://example.com/docs');
  assert.equal(canonicalWebUrl('localhost:3000'), 'http://localhost:3000/');
});

test('recognizes tool name variants and ignores non-matching names or free text', () => {
  const messages: Message[] = [
    userRow('u1'),
    toolRow('t1', 'surface_open_browser', {url: 'https://a.example/one#frag'}, {uri: 'surface://browser/tab1', title: 'Alpha\u0007\nTitle'}),
    toolRow('t2', 'mcp__omgui-host__surface_navigate', {uri: 'surface://browser/tab1', url: 'https://b.example/start'}, {url: 'https://b.example/final', title: 'B'.repeat(100)}),
    toolRow('t3', 'mcp__surface-vm__surface_screenshot: Capture desktop', {uri: 'surface://vm/localhost:5900'}, 'Saved to /tmp/ignored-shot.png'),
    toolRow('t4', 'ns.surface_open_file', {path: 'reports/my%20file.pdf'}, 'Opened'),
    toolRow('t5', 'omgui/surface_click: Click button', {uri: 'surface://custom/panel-1', x: 1, y: 2}, 'Clicked'),
    toolRow('t6', 'surface_list', {uri: 'surface://vm/ignored'}, {items: ['surface://vm/other']}),
    toolRow('t7', 'surface_open_browser_v2', {url: 'https://ignored.example/'}),
    toolRow('t8', 'mysurface_open_browser', {url: 'https://ignored2.example/'}),
    toolRow('t9', 'surface_page_text', {uri: 'surface://custom/panel-1'}, 'See https://free-text.example/ and /tmp/free-text.pdf'),
    assistantRow('a1', 'Summary'),
  ];

  const refs = turnSurfaceReferences(messages, {working: false});
  const items = refs.get('a1');
  assert.ok(items);
  assert.equal(items.length, 5);
  assert.deepEqual(items[0], {target: {kind: 'url', value: 'https://a.example/one'}, label: 'AlphaTitle'});
  assert.equal(items[1].target.kind, 'url');
  assert.equal(items[1].target.value, 'https://b.example/final');
  assert.ok([...items[1].label].length <= 80);
  assert.deepEqual(items[2], {target: {kind: 'surface', value: 'surface://vm/localhost:5900'}, label: 'localhost:5900'});
  assert.deepEqual(items[3], {target: {kind: 'file', value: 'reports/my%20file.pdf'}, label: 'my%20file.pdf'});
  assert.deepEqual(items[4], {target: {kind: 'surface', value: 'surface://custom/panel-1'}, label: 'panel-1'});
});

test('only done tool rows count toward references and browser tab tracking', () => {
  const messages: Message[] = [
    userRow('u1'),
    toolRow('t1', 'surface_open_browser', {url: 'https://pending.example/'}, {uri: 'surface://browser/tab1'}, 'running'),
    toolRow('t2', 'surface_open_file', {path: 'failed.pdf'}, 'error', 'error'),
    toolRow('t3', 'surface_open_file', {path: 'cancelled.pdf'}, 'cancelled', 'cancelled'),
    toolRow('t4', 'surface_screenshot', {uri: 'surface://browser/tab1'}, 'ok', 'done'),
    toolRow('t5', 'surface_open_file', {path: 'good.pdf'}, 'ok', 'done'),
    {id: 't6', role: 'tool', text: 'surface_open_file\n\nInput:\n{"path":"no-activity.pdf"}'},
    assistantRow('a1'),
  ];

  const refs = turnSurfaceReferences(messages, {working: false});
  assert.deepEqual(refs.get('a1'), [{target: {kind: 'file', value: 'good.pdf'}, label: 'good.pdf'}]);
});

test('resolves browser tabN across turns and skips unknown tabs and docs URIs', () => {
  const messages: Message[] = [
    userRow('u1'),
    toolRow('t1', 'surface_open_browser', {url: 'https://one.example/page'}, {uri: 'surface://browser/tab1', title: 'One'}),
    toolRow('t2', 'surface_document_data', {uri: 'surface://docs/1'}, {pages: 3}),
    assistantRow('a1'),
    userRow('u2'),
    toolRow('t3', 'surface_elements', {uri: 'surface://browser/tab1'}, 'ok'),
    toolRow('t4', 'surface_scroll', {uri: 'surface://browser/tab99'}, 'ok'),
    toolRow('t5', 'surface_type', {uri: 'surface://docs/2', text: 'hi'}, 'ok'),
    assistantRow('a2'),
    userRow('u3'),
    toolRow('t6', 'surface_navigate', {uri: 'surface://browser/tab1', url: 'https://two.example/next'}, 'Navigated'),
    assistantRow('a3-first', 'Working on it.'),
    toolRow('t7', 'surface_page_text', {uri: 'surface://browser/tab1'}, 'body'),
    assistantRow('a3-last', 'All done.'),
  ];

  const refs = turnSurfaceReferences(messages, {working: false});
  assert.deepEqual(refs.get('a1'), [{target: {kind: 'url', value: 'https://one.example/page'}, label: 'One'}]);
  assert.deepEqual(refs.get('a2'), [{target: {kind: 'url', value: 'https://one.example/page'}, label: 'one.example'}]);
  assert.equal(refs.get('a3-first'), undefined);
  assert.deepEqual(refs.get('a3-last'), [{target: {kind: 'url', value: 'https://two.example/next'}, label: 'two.example'}]);
});

test('dedupes turn references and excludes targets already linked in assistant Markdown', () => {
  const messages: Message[] = [
    userRow('u1'),
    toolRow('t1', 'surface_open_file', {path: 'docs/report.pdf'}, 'ok'),
    toolRow('t2', 'surface_open_file', {path: '/repo/docs/report.pdf'}, 'ok'),
    toolRow('t3', 'surface_open_file', {path: 'docs/extra.pdf'}, 'ok'),
    toolRow('t4', 'surface_open_browser', {url: 'https://example.com/guide#top'}, {uri: 'surface://browser/tab1', title: 'Guide'}),
    toolRow('t5', 'surface_open_browser', {url: 'https://unlinked.example/'}, {uri: 'surface://browser/tab2', title: 'Unlinked'}),
    toolRow('t6', 'surface_screenshot', {uri: 'surface://vm/localhost:5900'}, 'ok'),
    assistantRow('a1', 'See [report](./docs/report.pdf) and [guide](https://example.com/guide) and [vm](surface://vm/localhost:5900).'),
  ];

  const refs = turnSurfaceReferences(messages, {working: false, cwd: '/repo'});
  assert.deepEqual(refs.get('a1'), [
    {target: {kind: 'file', value: 'docs/extra.pdf'}, label: 'extra.pdf'},
    {target: {kind: 'url', value: 'https://unlinked.example/'}, label: 'Unlinked'},
  ]);
});

test('caps references per turn at 6 in oldest-first order', () => {
  const messages: Message[] = [userRow('u1')];
  for (let i = 1; i <= 8; i++) {
    messages.push(toolRow(`t${i}`, 'surface_open_file', {path: `file-${i}.pdf`}, 'ok'));
  }
  messages.push(assistantRow('a1', 'Look at [first](file-1.pdf).'));

  const refs = turnSurfaceReferences(messages, {working: false});
  assert.deepEqual(refs.get('a1')?.map(item => item.label), [
    'file-2.pdf',
    'file-3.pdf',
    'file-4.pdf',
    'file-5.pdf',
    'file-6.pdf',
    'file-7.pdf',
  ]);
});

test('excludes the in-progress last turn while working', () => {
  const messages: Message[] = [
    userRow('u1'),
    toolRow('t1', 'surface_open_file', {path: 'one.pdf'}, 'ok'),
    assistantRow('a1'),
    userRow('u2'),
    toolRow('t2', 'surface_open_file', {path: 'two.pdf'}, 'ok'),
    assistantRow('a2'),
  ];

  const whileWorking = turnSurfaceReferences(messages, {working: true});
  assert.equal(whileWorking.has('a1'), true);
  assert.equal(whileWorking.has('a2'), false);

  const settled = turnSurfaceReferences(messages, {working: false});
  assert.equal(settled.has('a1'), true);
  assert.equal(settled.has('a2'), true);
});

test('reuses arrays from previous map when content is unchanged', () => {
  const base: Message[] = [
    userRow('u1'),
    toolRow('t1', 'surface_open_file', {path: 'one.pdf'}, 'ok'),
    assistantRow('a1'),
  ];
  const first = turnSurfaceReferences(base, {working: false});
  const second = turnSurfaceReferences([...base, userRow('u2'), toolRow('t2', 'surface_open_file', {path: 'two.pdf'}, 'ok'), assistantRow('a2')], {
    working: false,
    previous: first,
  });

  assert.equal(second.get('a1'), first.get('a1'));
  assert.deepEqual(second.get('a2'), [{target: {kind: 'file', value: 'two.pdf'}, label: 'two.pdf'}]);

  const third = turnSurfaceReferences([...base, userRow('u2'), toolRow('t2', 'surface_open_file', {path: 'two.pdf'}, 'ok'), assistantRow('a2')], {
    working: false,
    previous: second,
  });
  assert.equal(third, second);
});

test('ignores malformed JSON and oversized sections without throwing', () => {
  const oversized = 'x'.repeat(17 * 1024);
  const messages: Message[] = [
    userRow('u1'),
    toolRow('t1', 'surface_open_browser', '{not json', {uri: 'surface://browser/tab1'}),
    toolRow('t2', 'surface_open_file', {path: 'ok.pdf', padding: oversized}, 'ok'),
    toolRow('t3', 'surface_open_browser', {url: 'https://valid.example/'}, oversized),
    toolRow('t4', 'surface_navigate', {uri: 'surface://browser/tab2', url: 'https://nav.example/'}, '{bad result json'),
    assistantRow('a1'),
  ];

  const refs = turnSurfaceReferences(messages, {working: false});
  assert.deepEqual(refs.get('a1'), [
    {target: {kind: 'url', value: 'https://valid.example/'}, label: 'valid.example'},
    {target: {kind: 'url', value: 'https://nav.example/'}, label: 'nav.example'},
  ]);
});
