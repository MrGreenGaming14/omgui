import assert from 'node:assert/strict';
import {test} from 'node:test';
import {projectToolsRequests} from './projectTools';

const {listProjectFiles, readProjectFile} = projectToolsRequests;

test('file IPC accepts a session and discrete names, never an authorized root from the caller', () => {
  assert.deepEqual(listProjectFiles.parse(['session-1', []]), ['session-1', []]);
  assert.deepEqual(readProjectFile.parse(['session-1', ['public docs', 'départs.txt']]),
    ['session-1', ['public docs', 'départs.txt']]);
  for (const request of [listProjectFiles, readProjectFile]) {
    for (const args of [
      ['session-1', ['docs'], '/unauthorized/root'],
      ['session-1', {root: '/unauthorized/root', segments: ['docs']}],
      ['/unauthorized/root', ['docs']],
      ['session-1', 'docs/departures.txt'],
      ...['', '.', '..', '../elsewhere', '/etc', '..\\x', 'C:reparse', 'name\0.txt', '\ud800', 'ü'.repeat(128)]
        .map(segment => ['session-1', [segment]]),
      ['session-1', new Array(1)],
      ['session-1', Array<string>(65).fill('folder')],
    ]) {
      assert.throws(() => request.parse(args), TypeError);
    }
  }
  assert.throws(() => readProjectFile.parse(['session-1', []]), TypeError);
});
