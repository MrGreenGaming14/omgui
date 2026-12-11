import assert from 'node:assert/strict';
import {test} from 'node:test';
import {createActionSession} from './actionSession';

test('a run can move the target away from the session selected before it started', () => {
  const session = createActionSession();
  session.begin();
  session.move(null);
  assert.equal(session.resolve('old-session'), null, 'session.new targets the new-session draft');
  session.move('next-session');
  assert.equal(session.resolve('old-session'), 'next-session');
});

test('an unresolved navigation fails closed instead of reusing the previous selection', () => {
  const session = createActionSession();
  session.begin();
  session.move(undefined);
  assert.throws(() => session.resolve('old-session'), /could not resolve the destination session/);
});

test('each run starts and ends with the current selection', () => {
  const session = createActionSession();
  session.move('leftover');
  session.begin();
  assert.equal(session.resolve('current'), 'current');
  session.move('next-session');
  session.end();
  assert.equal(session.resolve('current'), 'current');
});
