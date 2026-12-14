import assert from 'node:assert/strict';
import {test} from 'node:test';
import {projectToolsRequests} from './projectTools';

const {listProjectFiles, readProjectFile, searchProjectFiles, projectDiff, terminalStart, terminalSubmit} = projectToolsRequests;

test('file IPC accepts a session and discrete names, never an authorized root from the caller', () => {
  assert.deepEqual(listProjectFiles.parse(['session-1', []]), ['session-1', []]);
  assert.deepEqual(readProjectFile.parse(['session-1', ['public docs', 'départs.txt']]),
    ['session-1', ['public docs', 'départs.txt']]);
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
    assert.throws(() => readProjectFile.parse(args), TypeError);
  }
  assert.throws(() => readProjectFile.parse(['session-1', []]), /Choose a project file/);
  assert.throws(() => listProjectFiles.parse(['session-1', ['docs'], '/unauthorized/root']), /expects 2 arguments/);
  assert.throws(() => listProjectFiles.parse(['session-1', ['..']]), /Invalid project file path/);
});

test('project searches support relative scopes but cannot choose a filesystem root', () => {
  assert.deepEqual(searchProjectFiles.parse(['harbor', 'src/calc.py']), ['harbor', 'src/calc.py']);
  assert.throws(() => searchProjectFiles.parse(['/tmp', 'calc.py']), /Invalid session ID/);
  assert.throws(() => searchProjectFiles.parse(['harbor', 'src/../calc.py']), /Invalid project file search query/);
  assert.throws(() => searchProjectFiles.parse(['harbor', 'calc.py', '/tmp']), /expects 2 arguments/);
  assert.throws(() => projectDiff.parse(['/tmp']), /Invalid session ID/);
});

test('terminal requests accept a handle rather than a path and submit a single command line', () => {
  const handle = '00000000-0000-4000-8000-000000000001';
  assert.deepEqual(terminalSubmit.parse(['harbor', handle, 'pwd']), ['harbor', handle, 'pwd']);
  assert.throws(() => terminalStart.parse(['harbor', '../bad']), /Invalid terminal handle/);
  for (const separator of ['\n', '\r', '\r\n', '\u2028', '\u2029', '\0']) {
    assert.throws(() => terminalSubmit.parse(['harbor', handle, `one${separator}two`]), /Run one line at a time/);
  }
});
