import assert from 'node:assert/strict';
import {test} from 'node:test';
import {outgoingMessage, reconcileOutgoing} from './outgoing';
import {emptyDraft} from './promptDraft';

const draft = {...emptyDraft, text: 'Check again'};
const user = {id: '1', role: 'user', text: draft.text};
const echo = {...user, id: '2'};

test('a repeated prompt stays pending through an early echo and becomes a single sent message on acceptance', () => {
  const outgoing = outgoingMessage(draft, [user]);
  const before = reconcileOutgoing([user], [outgoing]);
  assert.deepEqual(before.messages.map(row => [row.role, row.text]), [['user', draft.text], ['sending', draft.text]]);
  const transcript = [user, echo, {id: '3', role: 'assistant', text: 'Done'}];
  assert.deepEqual(reconcileOutgoing(transcript, [outgoing]).messages.map(row => row.role), ['user', 'sending', 'assistant']);
  const delivered = reconcileOutgoing(transcript, [{...outgoing, accepted: true}]);
  assert.equal(delivered.complete, true);
  assert.deepEqual(delivered.messages, transcript);
});

test('acceptance before the first journal update bridges the gap without duplicating the echo', () => {
  const outgoing = outgoingMessage(draft);
  assert.equal(reconcileOutgoing([], [outgoing]).messages[0].role, 'sending');
  const accepted = {...outgoing, accepted: true};
  const bridge = reconcileOutgoing([], [accepted]);
  assert.equal(bridge.complete, false);
  assert.equal(bridge.messages[0].role, 'user');
  assert.equal(bridge.messages[0].text, draft.text);
  assert.deepEqual(reconcileOutgoing([user], [accepted]), {messages: [user], complete: true});
});

test('identical queued drafts retain separate actions through queue and journal updates', () => {
  const first = {...outgoingMessage(draft), queueId: 'queue:1'};
  const queued = {...user, role: 'queued', id: first.queueId};
  const second = outgoingMessage(draft, [queued]);
  const next = {...queued, id: 'queue:2'};
  assert.deepEqual(reconcileOutgoing([queued], [first, second]).messages.map(row => row.role), ['queued', 'sending']);
  assert.deepEqual(reconcileOutgoing([queued, next], [first, second]).messages, [queued, next]);
  const waiting = {...second, queueId: next.id};
  assert.deepEqual(reconcileOutgoing([user, next], [{...first, accepted: true}, waiting]).messages, [user, next]);
  assert.deepEqual(reconcileOutgoing([user, echo], [{...first, accepted: true}, waiting]).messages.map(row => row.role), ['user', 'sending']);
});
