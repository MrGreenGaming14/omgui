import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import {requests} from '../shared/ipc';
import {createOmguiBridge} from './bridge';

const limit = 8 * 1024;
const asciiAtLimit = 'a'.repeat(limit);
const multibyteAtLimit = 'é'.repeat(limit / 2);
const invalidArguments: unknown[][] = [
  [`${asciiAtLimit}a`],
  [`${multibyteAtLimit}a`],
  [{source: 'flowchart LR'}],
  [],
  ['flowchart LR', true],
];

test('Mermaid preview IPC caps UTF-8 bytes and rejects malformed arguments at main ingress', () => {
  const {parse} = requests.renderMermaidPreview;
  for (const source of [asciiAtLimit, multibyteAtLimit]) {
    assert.deepEqual(parse([source]), [source]);
  }
  for (const args of invalidArguments) {
    assert.throws(() => parse(args), TypeError);
  }
});

test('Mermaid preview rejects an oversized UTF-8 payload before privileged invoke', async () => {
  const invoke = mock.fn(async () => ({status: 'invalid'}));
  const api = createOmguiBridge({invoke, sendSync: () => assert.fail('Unexpected synchronous IPC')}, () => false);
  await assert.rejects(api.renderMermaidPreview(`${multibyteAtLimit}a`), TypeError);
  assert.equal(invoke.mock.callCount(), 0);
});
