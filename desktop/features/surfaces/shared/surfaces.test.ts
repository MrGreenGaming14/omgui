import assert from 'node:assert/strict';
import {test} from 'node:test';
import {
  parseSurfaceDocument, parseSurfaceEntry, parseSurfaceFrame, parseSurfaceInput, parseSurfacePreview,
  parseSurfacePreviewTarget, parseSurfaceUrl, parseSurfacesSnapshot,
} from './surfaces';
import {surfacesRequests} from './wiring';

const entry = {
  uri: 'surface://docs/1', name: 'report.pdf', server: 'docs', mode: 'document', width: 612, height: 792,
  shared: false, version: 2, problem: null,
};

const snapshot = {
  revision: '7',
  browser: {label: 'Google Chrome', sandbox: true},
  capture: 'screencast',
  virtualDisplayUnavailable: 'needs Linux (Xvfb)',
  capturePending: false,
  open: [entry],
  available: [{uri: 'surface://vm/localhost:5900', name: 'localhost:5900', server: 'vm', mode: 'pixel', width: 0, height: 0}],
};

test('surfaces snapshots parse, and an unchanged wait reads as null', () => {
  assert.deepEqual(parseSurfacesSnapshot(JSON.stringify(snapshot)), snapshot);
  assert.equal(parseSurfacesSnapshot(null), null);
  assert.equal(parseSurfacesSnapshot(undefined), null);
  assert.deepEqual(parseSurfacesSnapshot(JSON.stringify({...snapshot, browser: null}))?.browser, null);

  for (const bad of [
    {...snapshot, revision: 'x'},
    {...snapshot, capture: 'raw'},
    {...snapshot, open: [{...entry, mode: 'video'}]},
    {...snapshot, open: [{...entry, uri: '/tmp/report.pdf'}]},
    {...snapshot, open: [{...entry, name: 'a\u0000b'}]},
    {...snapshot, open: [{...entry, shared: 'no'}]},
    {...snapshot, browser: {label: 'Chrome'}},
  ]) {
    assert.throws(() => parseSurfacesSnapshot(JSON.stringify(bad)), TypeError);
  }
  assert.deepEqual(parseSurfaceEntry(JSON.stringify(entry)), entry);
});

test('frames carry a picture with its type, or only a problem', () => {
  const data = new Uint8Array([1, 2, 3]);
  assert.deepEqual(parseSurfaceFrame({generation: 4, width: 2, height: 1, mime: 'image/png', data, problem: null}),
    {generation: 4, width: 2, height: 1, mime: 'image/png', data, problem: null});
  assert.deepEqual(parseSurfaceFrame({generation: 5, width: 0, height: 0, mime: '', data: null, problem: 'The surface closed'}),
    {generation: 5, width: 0, height: 0, mime: '', data: null, problem: 'The surface closed'});
  assert.equal(parseSurfaceFrame(null), null);
  assert.throws(() => parseSurfaceFrame({generation: 1, width: 1, height: 1, mime: 'image/svg+xml', data, problem: null}));
  assert.throws(() => parseSurfaceFrame({generation: 1, width: 1, height: 1, mime: 'image/png', data: null, problem: null}));
  assert.throws(() => parseSurfaceFrame({generation: 1, width: 1, height: 1, mime: '', data, problem: null}));
  assert.throws(() => parseSurfaceFrame({generation: -1, width: 1, height: 1, mime: 'image/png', data, problem: null}));
});

test('documents parse their pages and links', () => {
  const document = {version: 1, format: 'pdf', pages: [
    {width: 612, height: 792, links: [{x: 1, y: 2, width: 3, height: 4, page: 1, url: null}]},
    {width: 612, height: 792, links: [{x: 0, y: 0, width: 10, height: 10, page: null, url: 'https://example.com'}]},
  ]};
  assert.deepEqual(parseSurfaceDocument(JSON.stringify(document)), document);
  assert.throws(() => parseSurfaceDocument(JSON.stringify({...document, pages: [{width: -1, height: 1, links: []}]})));
  assert.throws(() => parseSurfaceDocument(JSON.stringify({...document, pages: [{width: 1, height: 1, links: [{x: 0}]}]})));
});

test('page addresses keep to web pages', () => {
  assert.equal(parseSurfaceUrl('  example.com/a?b '), 'example.com/a?b');
  assert.equal(parseSurfaceUrl('localhost:8080'), 'localhost:8080');
  assert.equal(parseSurfaceUrl('HTTPS://example.com'), 'HTTPS://example.com');
  for (const bad of ['', '   ', 'file:///C:/secret.txt', 'chrome://flags', 'data:text/html,x', 'about:blank',
    'javascript:alert(1)', 'mailto:me@example.com', 'ftp://host/x', 'a\nb', 7]) {
    assert.throws(() => parseSurfaceUrl(bad), TypeError);
  }
});

test('input keeps to the surface protocol', () => {
  const modifiers = {shift: false, ctrl: false, alt: true, meta: false};
  for (const input of [
    {kind: 'mouseMove', x: 0, y: 8192},
    {kind: 'mouseButton', x: 1, y: 2, button: 'back', pressed: true, modifiers},
    {kind: 'scroll', x: 1, y: 2, dx: -40, dy: 120, modifiers},
    {kind: 'key', key: 'ArrowLeft', code: 'ArrowLeft', pressed: false, modifiers},
    {kind: 'text', text: 'ü'},
    {kind: 'resize', width: 1280, height: 720},
  ]) {
    assert.deepEqual(parseSurfaceInput(input), input);
  }
  for (const bad of [
    {kind: 'mouseMove', x: Number.NaN, y: 0},
    {kind: 'mouseMove', x: 8193, y: 0},
    {kind: 'mouseButton', x: 1, y: 2, button: 'thumb', pressed: true, modifiers},
    {kind: 'mouseButton', x: 1, y: 2, button: 'left', pressed: true, modifiers: {...modifiers, hyper: true}},
    {kind: 'key', key: '', code: 'KeyA', pressed: true, modifiers},
    {kind: 'text', text: '\u001b[2J'},
    {kind: 'resize', width: 1.5, height: 720},
    {kind: 'exec', command: 'calc'},
    'mouseMove',
  ]) {
    assert.throws(() => parseSurfaceInput(bad), TypeError);
  }
  assert.throws(() => surfacesRequests.surfacesFrame.parse([null, 'surface://vm/a', 1.5, 0]), TypeError);
  assert.throws(() => surfacesRequests.surfacesSnapshot.parse([null, null, 60_000]), TypeError);
});

function png(width: number, height: number, extra = 0): Uint8Array {
  const bytes = new Uint8Array(33 + extra);
  bytes.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52]);
  const view = new DataView(bytes.buffer);
  view.setUint32(16, width);
  view.setUint32(20, height);
  return bytes;
}

test('preview targets keep only decoded session paths, open surfaces and web pages', () => {
  for (const value of ['dir/a.png', './out/a.png', 'a.pdf', '/tmp/work/a b.png', 'dir\\a.png']) {
    assert.deepEqual(parseSurfacePreviewTarget({kind: 'file', value}), {kind: 'file', value});
  }
  for (const value of ['../x', 'a/../b', '/tmp/../etc/passwd', 'file:///etc/passwd', 'file:/etc/passwd', 'a\u0000b', '', ' a/b', 'a//b',
    'dir/', '//host/share/a.pdf', '\\\\host\\share', 'https://example.com/a.png', 'a'.repeat(5_000)]) {
    assert.throws(() => parseSurfacePreviewTarget({kind: 'file', value}), TypeError, value.slice(0, 40));
  }
  assert.deepEqual(parseSurfacePreviewTarget({kind: 'surface', value: 'surface://docs/1'}), {kind: 'surface', value: 'surface://docs/1'});
  assert.throws(() => parseSurfacePreviewTarget({kind: 'surface', value: '/tmp/a.pdf'}), /Invalid surface/);
  assert.deepEqual(parseSurfacePreviewTarget({kind: 'url', value: 'https://example.com/a'}), {kind: 'url', value: 'https://example.com/a'});
  for (const value of ['file:///etc/passwd', 'chrome://settings', 'javascript:alert(1)', 'data:text/html,x', '']) {
    assert.throws(() => parseSurfacePreviewTarget({kind: 'url', value}), TypeError, value);
  }
  for (const bad of [null, 'file', [], {kind: 'file'}, {kind: 'file', value: 'a.png', extra: 1}, {kind: 'pty', value: 'a'}, {kind: 'file', value: 3}]) {
    assert.throws(() => parseSurfacePreviewTarget(bad), TypeError);
  }
});

test('previews carry a small PNG, the original size and an open surface only by its URI', () => {
  const data = png(640, 360);
  assert.equal(parseSurfacePreview(null), null);
  assert.equal(parseSurfacePreview(undefined), null);
  assert.deepEqual(parseSurfacePreview({data, width: 12_000, height: 9_000, pages: 3, uri: undefined}),
    {data, width: 12_000, height: 9_000, pages: 3, uri: null});
  assert.equal(parseSurfacePreview({data, width: 1, height: 1, pages: 0, uri: 'surface://docs/1'})?.uri, 'surface://docs/1');
  for (const bad of [
    {data: new Uint8Array(40), width: 1, height: 1, pages: 0, uri: null},
    {data: png(641, 10), width: 1, height: 1, pages: 0, uri: null},
    {data: png(10, 0), width: 1, height: 1, pages: 0, uri: null},
    {data: png(10, 10, 3 * 1024 * 1024), width: 1, height: 1, pages: 0, uri: null},
    {data: [137, 80], width: 1, height: 1, pages: 0, uri: null},
    {data, width: 0, height: 1, pages: 0, uri: null},
    {data, width: 1, height: 1.5, pages: 0, uri: null},
    {data, width: 1, height: 1, pages: -1, uri: null},
    {data, width: 1, height: 1, pages: 0, uri: '/tmp/x'},
  ]) {
    assert.throws(() => parseSurfacePreview(bad), TypeError);
  }
});

test('preview and session file requests take exactly a session and one checked target', () => {
  const target = {kind: 'file', value: 'out/a.png'};
  assert.deepEqual(surfacesRequests.surfacesPreview.parse(['local-session', target]), ['local-session', target]);
  assert.deepEqual(surfacesRequests.surfacesOpenSessionFile.parse(['local-session', './out/a.png']), ['local-session', './out/a.png']);
  assert.throws(() => surfacesRequests.surfacesPreview.parse(['local-session']), /expects 2 arguments/);
  assert.throws(() => surfacesRequests.surfacesPreview.parse(['local-session', target, 'x']), /expects 2 arguments/);
  assert.throws(() => surfacesRequests.surfacesPreview.parse([null, target]), /Invalid session ID/);
  assert.throws(() => surfacesRequests.surfacesPreview.parse(['../x', target]), /Invalid session ID/);
  assert.throws(() => surfacesRequests.surfacesOpenSessionFile.parse([null, 'a.png']), /Invalid session ID/);
  assert.throws(() => surfacesRequests.surfacesOpenSessionFile.parse(['local-session', '../a.png']), /Invalid file path/);
  assert.throws(() => surfacesRequests.surfacesOpenSessionFile.parse(['local-session']), /expects 2 arguments/);
});
