import assert from 'node:assert/strict';
import {test} from 'node:test';
import {DETACHED_DOCUMENT_RESOURCE_TYPES} from './api';
import {DETACHED_DOCUMENT_URL, isDetachedDocumentResourceType} from './wiring';
import {detachedDocumentCSP} from './detachedView';

test('detached documents allow only approved styles, fonts and images from the application origin', () => {
  assert.equal(DETACHED_DOCUMENT_URL, 'about:blank');
  assert.deepEqual([...DETACHED_DOCUMENT_RESOURCE_TYPES], ['stylesheet', 'font', 'image']);
  for (const type of DETACHED_DOCUMENT_RESOURCE_TYPES) assert.equal(isDetachedDocumentResourceType(type), true);
  for (const type of ['script', 'xhr', 'other', 'webSocket', 'media', 'subFrame', 'mainFrame']) {
    assert.equal(isDetachedDocumentResourceType(type), false, type);
  }

  const packaged = detachedDocumentCSP('file:///desktop/dist/renderer/index.html');
  assert.match(packaged, /^default-src 'none'; script-src 'none'; /);
  assert.match(packaged, /style-src 'self' file: 'unsafe-inline';/);
  assert.match(packaged, /font-src 'self' file: data:;/);
  assert.match(packaged, /img-src 'self' file: data:;/);
  for (const directive of [
    'connect-src', 'media-src', 'frame-src', 'child-src', 'worker-src', 'object-src', 'base-uri', 'form-action',
  ]) {
    assert.match(packaged, new RegExp(`(?:^|; )${directive} 'none'(?:;|$)`), directive);
  }

  const development = detachedDocumentCSP('http://127.0.0.1:3030/app/renderer/dev.html');
  assert.match(development, /style-src http:\/\/127\.0\.0\.1:3030 'self' 'unsafe-inline';/);
  assert.match(development, /font-src http:\/\/127\.0\.0\.1:3030 'self' data:;/);
  assert.match(development, /img-src http:\/\/127\.0\.0\.1:3030 'self' data:;/);
  assert.match(development, /script-src 'none';/);
});
