import assert from 'node:assert/strict';
import {test} from 'node:test';
import {hostPromptAnswer, toolsRequests} from './tools';

const prompts = toolsRequests.toolsHostPrompts;
const answer = toolsRequests.toolsAnswerHostPrompt;

test('a host key answer names one live question and exactly trust or reject', () => {
  assert.deepEqual(prompts.parse([]), []);
  assert.deepEqual(answer.parse([7, 'Trust']), [7, 'Trust']);
  assert.deepEqual(answer.parse([7, 'Reject']), [7, 'Reject']);
  assert.equal(hostPromptAnswer('Reject'), 'Reject');
  assert.throws(() => answer.parse([0, 'Trust']), TypeError);
  assert.throws(() => answer.parse([-1, 'Trust']), TypeError);
  assert.throws(() => answer.parse([1.5, 'Trust']), TypeError);
  assert.throws(() => answer.parse(['7', 'Trust']), TypeError);
  assert.throws(() => answer.parse([7, 'Allow']), TypeError);
  assert.throws(() => answer.parse([7, 'trust']), TypeError);
  assert.throws(() => answer.parse([7]), TypeError);
});

test('host limits reject invalid grants before a confirmation and count UTF-8 bytes', () => {
  const save = (allowedPaths: unknown[]) => toolsRequests.toolsSaveLimits.parse(['build', {
    readOnly: true, commands: false, autoApprove: false, allowedPaths,
  }])[1];
  const path = '/a' + 'é'.repeat(511);
  assert.deepEqual(save(['/', path]).allowedPaths, ['/', path]);
  for (const invalid of [['~/work'], ['relative'], ['/work/../other'], ['/work/..'], ['/srv', '/srv'],
    [path + 'a'], ['/work '], ['/a\nb'], [42], Array.from({length: 65}, (_, i) => `/${i}`)]) {
    assert.throws(() => save(invalid), TypeError);
  }
});
