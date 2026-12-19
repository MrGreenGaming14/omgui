import assert from 'node:assert/strict';
import {test} from 'node:test';
import {parseSessionExportExtension, parseSessionExportFormat, parseSessionImportResult} from './sessions';
import {sessionsRequests} from './wiring';

test('session transfer request parsers validate format, session ID and arity', () => {
  assert.deepEqual(sessionsRequests.importSession.parse([]), []);
  assert.throws(() => sessionsRequests.importSession.parse(['/tmp/session.jsonl']), /expects 0 arguments/);

  assert.deepEqual(sessionsRequests.exportSession.parse(['s-1', 'native']), ['s-1', 'native']);
  assert.deepEqual(sessionsRequests.exportSession.parse(['s-1', 'xml']), ['s-1', 'xml']);
  assert.throws(() => sessionsRequests.exportSession.parse(['../s-1', 'native']), /Invalid session ID/);
  assert.throws(() => sessionsRequests.exportSession.parse(['s-1', 'html']), /Invalid session export format/);
  assert.throws(() => sessionsRequests.exportSession.parse(['s-1', 'native', '/tmp/out.jsonl']), /expects 2 arguments/);
});

test('session transfer response parsers validate extensions, formats and imported IDs', () => {
  assert.equal(parseSessionExportFormat('native'), 'native');
  assert.equal(parseSessionExportFormat('xml'), 'xml');
  assert.throws(() => parseSessionExportFormat('json'), /Invalid session export format/);

  for (const ext of ['jsonl', 'json', 'xml']) {
    assert.equal(parseSessionExportExtension(ext), ext);
  }
  assert.throws(() => parseSessionExportExtension('html'), /Invalid session export extension/);

  assert.deepEqual(parseSessionImportResult({id: 'omgui-123'}), {id: 'omgui-123'});
  assert.throws(() => parseSessionImportResult({id: '../bad'}), /Invalid session ID/);
  assert.throws(() => parseSessionImportResult(null), /Invalid session import result/);
});
