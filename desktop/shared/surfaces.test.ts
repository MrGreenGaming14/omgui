import assert from 'node:assert/strict';
import {test} from 'node:test';
import {
  parseSurfaceDocument, parseSurfaceFrame, parseSurfaceInput, parseSurfaceUrl, parseSurfacesSnapshot,
  surfacesRequests,
} from './surfaces';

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
    {kind: 'mouseMove', x: 1, y: 2, command: 'calc'},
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
});

test('surface requests validate resource IDs, timing, and document scale', () => {
  assert.throws(() => surfacesRequests.surfacesFrame.parse([null, 'surface://vm/a', 1.5, 0]), /frame generation/);
  assert.throws(() => surfacesRequests.surfacesSnapshot.parse([null, null, 60_000]), /wait/);
  assert.throws(() => surfacesRequests.surfacesClose.parse([null, '/etc/passwd']), /Invalid surface/);
  assert.throws(() => surfacesRequests.surfacesConnect.parse([null, 'host 5900', '']), /host:port/);
  const page = [null, 'surface://docs/1', 0, 0] as const;
  assert.deepEqual(surfacesRequests.surfacesPage.parse([...page, 0.05]), [...page, 0.05]);
  assert.deepEqual(surfacesRequests.surfacesPage.parse([...page, 8]), [...page, 8]);
  for (const scale of [0.049, 8.01, Infinity]) {
    assert.throws(() => surfacesRequests.surfacesPage.parse([...page, scale]), /Invalid page scale/);
  }
});
