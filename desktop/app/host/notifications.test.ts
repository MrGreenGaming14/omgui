import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {SessionChanges} from '../shared/api';
import {decisionNotices, systemNotifier} from './notifications';

const question = {title: 'general has a question', body: 'Color: Which color should I use?'};
const approval = {title: 'general needs approval', body: 'Run command: pwd'};
const changed = (...sessions: string[]): SessionChanges => ({cursor: '1', resync: false, changed: sessions, removed: []});
const resync = {...changed(), resync: true};

function fixture() {
  const rows = new Map<string, ({id: string} & typeof question)[]>();
  const delivered: (typeof question)[] = [];
  const errors: unknown[] = [];
  const state = {background: false, reads: 0, beforeRead: async () => {}};
  const update = decisionNotices({async pendingDecisionNotices(_dir, ids) {
    state.reads++;
    await state.beforeRead();
    return JSON.stringify((ids ?? [...rows.keys()]).flatMap(session =>
      (rows.get(session) ?? []).map(row => ({session, ...row}))));
  }}, '/fixture', () => state.background, notice => delivered.push(notice), error => errors.push(error));
  return {rows, delivered, errors, state, update};
}

test('records the exact background question once across repeats, resyncs and unrelated updates', async () => {
  const {rows, delivered, state, update} = fixture();
  await update(resync);
  state.background = true;
  rows.set('chat', [{id: '7', ...question}]);
  await update(changed('chat'));
  await update(changed('chat'));
  await update(resync);
  const reads = state.reads;
  await update({...changed('chat'), deltas: [{session: 'chat', stream: 'a', from: 2, to: 3, id: '9', role: 'assistant', text: 'still writing'}]});
  assert.equal(state.reads, reads, 'text-only updates must not read pending decisions');
  assert.deepEqual(delivered, [question]);

  rows.set('other-chat', [{id: '7', ...question}]);
  await update(changed('other-chat'));
  assert.deepEqual(delivered, [question, question], 'decision IDs are scoped to each session');
});

test('focus changes do not announce already visible decisions; settled decisions leave the waiting set', async () => {
  const {rows, delivered, state, update} = fixture();
  rows.set('chat', [{id: '7', ...question}]);
  await update(resync);
  state.background = true;
  await update(changed('chat'));
  assert.deepEqual(delivered, []);

  rows.set('chat', [{id: '8', ...approval}]);
  state.beforeRead = async () => { state.background = false; };
  await update(changed('chat'));
  state.beforeRead = async () => {};
  state.background = true;
  await update(changed('chat'));
  assert.deepEqual(delivered, [], 'refocusing before delivery leaves the card in the UI only');

  rows.delete('chat');
  await update({...changed(), removed: ['chat']});
  rows.set('chat', [{id: '7', ...question}]);
  await update(changed('chat'));
  assert.deepEqual(delivered, [question], 'session removal retires its decision IDs');
});

test('a failed snapshot recovers pending requests in other sessions without replaying previous notices', async () => {
  const {rows, delivered, errors, state, update} = fixture();
  state.background = true;
  rows.set('chat', [{id: '7', ...question}]);
  await update(changed('chat'));
  rows.set('elsewhere', [{id: '3', ...approval}]);
  const failure = new Error('projection unavailable');
  state.beforeRead = async () => { throw failure; };
  await update(changed('elsewhere'));
  await update(changed('elsewhere'));
  assert.deepEqual(errors, [failure]);
  state.beforeRead = async () => {};
  await update(changed('chat'));
  assert.deepEqual(delivered, [question, approval]);
});

test('the system-notifications opt-out blocks both decision and tray delivery', () => {
  const delivered: (typeof question)[] = [];
  const show = (notice: typeof question) => delivered.push(notice);
  const tray = {title: 'OMGUI is still running in the system tray', body: ''};
  for (const setting of ['1', '0']) {
    const notify = systemNotifier(show, setting);
    notify?.(question);
    notify?.(tray);
    assert.deepEqual(delivered, setting === '1' ? [] : [question, tray]);
  }
});
