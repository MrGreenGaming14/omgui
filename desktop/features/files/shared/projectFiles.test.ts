import assert from 'node:assert/strict';
import {test} from 'node:test';
import {projectToolsRequests} from '../../projects/shared/projectTools';

const {listProjectFiles, readProjectFile} = projectToolsRequests;

test('file IPC accepts a session and discrete names, never an authorized root from the caller', () => {
  assert.throws(() => listProjectFiles.parse(['session-1', []]), TypeError);
  assert.deepEqual(readProjectFile.parse(['session-1', ['public docs', 'départs.txt'], undefined]),
    ['session-1', ['public docs', 'départs.txt'], undefined]);
  assert.deepEqual(listProjectFiles.parse(['session-1', [], 'Release / plan']),
    ['session-1', [], 'Release / plan']);
  for (const request of [listProjectFiles, readProjectFile]) {
    for (const args of [
      ['session-1', ['docs'], {root: '/unauthorized/root'}],
      ['session-1', ['docs'], 7],
      ['session-1', ['docs'], null],
      ['session-1', {root: '/unauthorized/root', segments: ['docs']}],
      ['/unauthorized/root', ['docs']],
      ['session-1', 'docs/departures.txt'],
      ...['', '.', '..', '../elsewhere', '/etc', '..\\x', 'C:reparse', 'name\0.txt', '\ud800', 'ü'.repeat(128)]
        .map(segment => ['session-1', [segment]]),
      ['session-1', new Array(1)],
      ['session-1', Array<string>(65).fill('folder')],
    ]) {
      assert.throws(() => request.parse(args.length === 2 ? [...args, 'Alpha'] : args), TypeError);
    }
  }
  assert.throws(() => readProjectFile.parse(['session-1', [], 'Alpha']), TypeError);
});
