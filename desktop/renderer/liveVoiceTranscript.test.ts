import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {VoiceTurn} from '../shared/voice';
import {updateVoiceTranscript, voiceAnchors, type VoiceBlock} from './liveVoiceTranscript';

function turn(role: VoiceTurn['role'], turn: string, text: string, isFinal = true): VoiceTurn {
  return {role, turn, text, isFinal};
}

function block(token: string, after?: string, turns: VoiceTurn[] = [], ended = false): VoiceBlock {
  return {token, after, turns, ended};
}

test('live voice keeps one row per role and exact turn ID, replacing partials but not completed speech', () => {
  const large = '18446744073709551614', next = '18446744073709551615';
  const previous = updateVoiceTranscript([], block('first', 'typed', [
    turn('assistant', large, 'First words…', false), turn('user', '10', 'A question'),
  ]));
  const completed = updateVoiceTranscript(previous, block('first', 'later', [
    turn('assistant', next, 'A later answer'), turn('assistant', large, 'A completed answer'),
    turn('user', large, 'A second question'), turn('user', '9', 'An earlier question'),
    turn('assistant', large, 'Stale partial', false),
  ]));
  assert.deepEqual(completed[0].turns.map(line => line.text), [
    'An earlier question', 'A question', 'A second question', 'A completed answer', 'A later answer',
  ]);
  assert.equal(completed[0].after, 'typed');
});

test('ending removes cut-off and empty lines, keeps closing words, and separates a restarted capture', () => {
  const previous = updateVoiceTranscript([], block('first', undefined, [
    turn('user', '1', 'Keep this'), turn('assistant', '2', 'Cut off…', false), turn('user', '3', 'No result', false),
  ]));
  const stopped = updateVoiceTranscript(previous, block('first', undefined, [
    turn('user', '3', ' '), turn('assistant', '4', 'Last words'),
  ], true));
  const restarted = updateVoiceTranscript(stopped, block('second', undefined, [turn('user', '1', 'Start again')]));
  const late = updateVoiceTranscript(restarted, block('first', undefined, [turn('assistant', '2', 'Late result')]));
  assert.deepEqual(late.map(({token, ended, turns}) => [token, ended, turns.map(line => line.text)]), [
    ['first', true, ['Keep this', 'Last words']], ['second', false, ['Start again']],
  ]);
});

test('voice dividers stay between the typed history before a capture and later typed messages', () => {
  const messages = [{id: 'typed-before'}, {id: 'typed-later'}, {id: 'queued'}];
  const history = [block('initial'), block('first', 'typed-before'), block('second', 'removed'), block('third', 'typed-later')];
  const anchors = voiceAnchors(messages, history);
  assert.deepEqual([...anchors].map(([index, blocks]) => [index, blocks.map(({token}) => token)]), [
    [-1, ['initial']], [0, ['first', 'second']], [1, ['third']],
  ]);
});
