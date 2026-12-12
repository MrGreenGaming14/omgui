import assert from 'node:assert/strict';
import {test} from 'node:test';
import {parseTranscriptFileLink} from './transcriptFileLink';

test('project file links accept relative names and percent-decode once', () => {
  assert.deepEqual(parseTranscriptFileLink('README'), ['README']);
  assert.deepEqual(parseTranscriptFileLink('./docs/caf%C3%A9%20notes.md'), ['docs', 'café notes.md']);
  assert.deepEqual(parseTranscriptFileLink('docs/%20a+b%23c%3Fd%20'), ['docs', ' a+b#c?d ']);
  assert.deepEqual(parseTranscriptFileLink('docs/%252E%252E/%252F'), ['docs', '%2E%2E', '%2F']);
});

test('project file links reject URL syntax, empty components, and traversal', () => {
  for (const href of [
    '/etc/passwd', '//host/share/file', '\\\\host\\share\\file', 'C:/file', 'C%3Afile',
    'https://host/file', 'file:///file', 'mailto:user@example.com',
    '', './', './/file', 'docs//file', 'docs/', '.', 'docs/./file',
    '../file', 'docs/../file', 'docs/%2e%2E/file', 'docs/.%2e/file',
    '%2Fetc/passwd', 'docs/a%2fb', 'docs/a%5Cb', 'file?query', 'file#fragment',
  ]) {
    assert.equal(parseTranscriptFileLink(href), undefined, JSON.stringify(href));
  }
});

test('project file links reject malformed encoding and control characters', () => {
  for (const href of ['file%', 'file%2', 'file%GG', 'file%C3%28', 'file\0', 'file%00', 'file%0A', 'file%7F']) {
    assert.equal(parseTranscriptFileLink(href), undefined, JSON.stringify(href));
  }
});

test('project file links enforce decoded segment and total path limits', () => {
  const encodedPath = Array<string>(16).fill('%61'.repeat(255)).join('/');
  assert.deepEqual(parseTranscriptFileLink(`./${encodedPath}`), Array<string>(16).fill('a'.repeat(255)));
  assert.equal(parseTranscriptFileLink(`${encodedPath}/a`), undefined);
  assert.equal(parseTranscriptFileLink('é'.repeat(128)), undefined);
  assert.equal(parseTranscriptFileLink(Array<string>(65).fill('dir').join('/')), undefined);
  assert.equal(parseTranscriptFileLink('%61'.repeat(4097)), undefined);
});
