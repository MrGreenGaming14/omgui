import assert from 'node:assert/strict';
import {test} from 'node:test';
import {createActionSession} from './actionSession';

test('a run can move the target away from the session selected before it started', () => {
  const session = createActionSession('old-session');
  session.move(null);
  assert.equal(session.resolve(), null, 'session.new targets the new-session draft');
  session.move('next-session');
  assert.equal(session.resolve(), 'next-session');
});

test('an unresolved navigation fails closed instead of reusing the previous selection', () => {
  const session = createActionSession('old-session');
  session.move(undefined);
  assert.throws(() => session.resolve(), /could not resolve the destination session/);
});

test('a cancelled launch does not route a prompt back to the previous session', async () => {
  const session = createActionSession('old-session');
  session.move(null);
  await assert.rejects(session.promptTarget(async () => undefined), /could not start the destination session/);
  assert.equal(session.resolve(), null);
});

test('a late launch updates only its own run and subsequent prompts reuse that destination', async () => {
  const first = createActionSession('previous');
  first.move(null);
  let finish!: (session: string) => void;
  const launch = new Promise<string>(resolve => { finish = resolve; });
  const launching = first.promptTarget(() => launch);
  const second = createActionSession('current');
  second.move('next-session');

  finish('launched');
  assert.equal(await launching, 'launched');
  assert.equal(second.resolve(), 'next-session');
  assert.equal(await first.promptTarget(async () => assert.fail('started a second session')), 'launched');
});
