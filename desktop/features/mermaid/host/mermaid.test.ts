import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import {createOmguiBridge} from '../../../app/composition/bridge';
import {requests} from '../../../app/composition/ipc';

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

test('Mermaid preview rejects oversized and malformed arguments before privileged invoke', async () => {
  const invoke = mock.fn(async () => ({status: 'invalid'}));
  const api = createOmguiBridge({invoke, sendSync: () => assert.fail('Unexpected synchronous IPC')}, () => false);
  for (const args of invalidArguments) {
    await assert.rejects(Reflect.apply(api.renderMermaidPreview, undefined, args), TypeError);
  }
  assert.equal(invoke.mock.callCount(), 0);
});
