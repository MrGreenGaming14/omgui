import assert from 'node:assert/strict';
import {test} from 'node:test';
import {domainScreensRequests} from './domainScreens';

const revision = 'd'.repeat(64);
const endpoint = {id: 'lab', api: 'openai-completions', baseUrl: 'http://localhost:1234/v1', models: ['team/model']};
const parse = (fields: Record<string, unknown>) => domainScreensRequests.modelsEdit.parse([
  revision, {kind: 'customProvider', value: {...endpoint, ...fields}},
]);

test('custom provider IPC accepts authentication choices and a separate keep-credentials edit', () => {
  for (const auth of ['none', 'oauth', 'apiKey', 'keep']) {
    const fields = {auth, apiKeyEnv: auth === 'apiKey' ? 'LOCAL_2_API_KEY' : ''};
    assert.deepEqual(parse(fields), [revision, {kind: 'customProvider', value: {...endpoint, ...fields}}]);
  }
});

test('model settings stamp accepts no project, null or a validated project name', () => {
  const request = domainScreensRequests.modelsSettingsStamp;
  assert.deepEqual(request.parse([]), [null]);
  assert.deepEqual(request.parse([undefined]), [null]);
  assert.deepEqual(request.parse([null]), [null]);
  assert.deepEqual(request.parse(['Orchard']), ['Orchard']);
  assert.deepEqual(request.parse(['name with spaces']), ['name with spaces']);
  for (const project of ['', 'x'.repeat(1025), 'bad\0name', 'bad' + String.fromCharCode(0xd800), 7, {}, true]) {
    assert.throws(() => request.parse([project]), /Invalid project name/);
  }
  for (const args of [['a', 'b'], [null, null], ['Orchard', undefined]]) {
    assert.throws(() => request.parse(args), /expects at most 1 argument/);
  }
});

test('custom provider IPC refuses raw keys, commands and ambiguous credential changes without echoing them', () => {
  for (const fields of [
    ...['', 'sk-fixture-secret', '!read fixture-secret', '$LOCAL_KEY', '2BAD', 'BAD KEY', 'LOWER_case', 'A\n', null].map(apiKeyEnv => ({auth: 'apiKey', apiKeyEnv})),
    ...['oauth', 'none', 'keep'].map(auth => ({auth, apiKeyEnv: 'LOCAL_KEY'})),
    {auth: 'fixture-secret', apiKeyEnv: ''}, {auth: 'none', apiKeyEnv: '', apiKey: 'fixture-secret'},
  ]) {
    assert.throws(() => parse(fields), error => {
      assert.ok(error instanceof TypeError);
      assert.doesNotMatch(error.message, /fixture-secret/);
      return true;
    });
  }
});
