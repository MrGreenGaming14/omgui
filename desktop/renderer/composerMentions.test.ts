import assert from 'node:assert/strict';
import {test} from 'node:test';
import {mentionCompletion, mentionTrigger, projectMention} from './composerMentions';

test('mention decoding keeps the surrounding text and does not capture ordinary email addresses', () => {
  const draft = 'Compare @"src/my draft.txt" with the original';
  assert.deepEqual(mentionCompletion(draft, draft.indexOf(' draft'), draft.indexOf(' draft')),
    {start: draft.indexOf('@'), end: draft.indexOf(' with'), query: 'src/my'});
  const email = 'Send to tester@example.com';
  assert.equal(mentionCompletion(email, email.length, email.length), null);
  assert.equal(mentionCompletion(draft, draft.length, draft.length), null);
});

test('explicit mentions insert a separated token and use harness quoting for special file names', () => {
  assert.deepEqual(mentionTrigger('leftRight', 4, 4), {value: ' @ ', caret: 6});
  assert.equal(projectMention('src/calc.py'), '@src/calc.py');
  assert.equal(projectMention('src/my data.csv'), '@"src/my data.csv"');
  assert.equal(projectMention('resources/@ref'), '@"resources/@ref"');
  assert.equal(projectMention('resources/a"b'), undefined);
});
