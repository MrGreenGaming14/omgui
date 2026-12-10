import assert from 'node:assert/strict';
import {test} from 'node:test';
import {pasteLimit, restoreDraft} from './promptDraft';
import {MAX_PROMPT_IMAGES, MAX_PROMPT_IMAGE_BYTES} from '../shared/promptImages';

const file = (name: string) => new File([name], `${name}.png`, {type: 'image/png'});

test('a rejected send restores its images before newer text and images', () => {
  const first = file('first'), second = file('second');
  const sent = {text: 'One\nTwo', images: [first]};
  assert.deepEqual(restoreDraft(sent, {text: 'Later', images: [second]}), {
    text: 'One\nTwo\n\nLater', images: [first, second],
  });
  assert.deepEqual(restoreDraft({text: '', images: [first]}, {text: 'Later', images: []}), {
    text: 'Later', images: [first],
  });
});

test('paste limits apply across the entire draft before decoding files', () => {
  const one = file('x');
  const images = Array<File>(MAX_PROMPT_IMAGES - 1).fill(one);
  assert.equal(pasteLimit(images, [one]), undefined);
  assert.match(pasteLimit(images, [one, one])!, /at most 8/);
  const large = new File([new ArrayBuffer(MAX_PROMPT_IMAGE_BYTES - 1)], 'large.png');
  assert.equal(pasteLimit([large], [one]), undefined);
  assert.match(pasteLimit([large], [one, one])!, /16 MiB/);
});
