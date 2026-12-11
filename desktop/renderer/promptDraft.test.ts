import assert from 'node:assert/strict';
import {test} from 'node:test';
import {activeImages, changeDraftText, emptyDraft, pasteImages, removeImage, restoreDraft, sendDraft, type Draft} from './promptDraft';
import {MAX_PROMPT_IMAGES, MAX_PROMPT_IMAGE_BYTES} from '../shared/promptImages';

const file = (name: string) => new File([name], `${name}.png`, {type: 'image/png'});

test('pasting replaces the selection, skips literal numbers, and leaves the rest of the text alone', () => {
  const draft = {...emptyDraft, text: '😀 replace here; literal [Image #1]'};
  const first = file('first'), second = file('second');
  const result = pasteImages(draft, [first, second], 3, 11);
  assert.equal(result.warning, undefined);
  assert.equal(result.inserted, '[Image #2] [Image #3] ');
  assert.equal(result.draft?.text, '😀 [Image #2] [Image #3] here; literal [Image #1]');
  assert.deepEqual(activeImages(result.draft!), [{number: 2, file: first}, {number: 3, file: second}]);
  assert.equal(pasteImages({...emptyDraft, text: 'word'}, [first], 4, 4).draft?.text, 'word [Image #1] ');
});

test('reordered and repeated references send each file once in text order', () => {
  const draft = pasteImages(emptyDraft, [file('one'), file('two'), file('three')], 0, 0).draft!;
  const reordered = {...draft, text: 'See [Image #3], [Image #1], [Image #3] and literal [Image #02].'};
  assert.deepEqual(activeImages(reordered), [draft.images[2], draft.images[0]]);
});

test('removing a tile erases all copies of its token without moving other bindings or the selection', () => {
  const {images} = pasteImages(emptyDraft, [file('one'), file('two')], 0, 0).draft!;
  const text = 'A [Image #1] [Image #2] B [Image #1] end';
  const edit = removeImage(text, 1, text.indexOf('[Image #2]'), text.length)!;
  const remaining = text.slice(0, edit.start) + edit.inserted + text.slice(edit.end);
  assert.equal(remaining, 'A [Image #2] B end');
  assert.equal(remaining.slice(edit.selectionStart, edit.selectionEnd), '[Image #2] B end');
  assert.deepEqual(activeImages({text: remaining, images}), [images[1]]);
  // A native undo restores the token, not a different file under the same number.
  assert.deepEqual(activeImages({text, images}), images);
});

test('a cancelled launch restores its snapshot without discarding text typed while it was open', () => {
  const sent = pasteImages({...emptyDraft, text: 'One\nTwo'}, [file('first')], 7, 7).draft!;
  const newer = changeDraftText(emptyDraft, 'Keep this new text too');
  const restored = restoreDraft(sent, newer);
  assert.equal(restored.text, 'One\nTwo [Image #1] \n\nKeep this new text too');
  assert.deepEqual(activeImages(restored), sent.images);
});

test('a rejected send restores original numbers and moves conflicting newer tokens and bindings', () => {
  const first = file('first'), second = file('second');
  const sent = {text: 'Earlier [Image #1] and literal [Image #3]', images: [{number: 1, file: first}], lastImage: 1};
  const unsent = {text: '[Image #1] Later [Image #1] [Image #2] [Image #3]', images: [{number: 1, file: second}], lastImage: 1};
  const restored = restoreDraft(sent, unsent);
  assert.equal(restored.text, `${sent.text}\n\n[Image #4] Later [Image #4] [Image #2] [Image #3]`);
  assert.deepEqual(activeImages(restored), [{number: 1, file: first}, {number: 4, file: second}]);
});

test('a newer literal does not start referring to an older file when a send is restored', () => {
  const sent = pasteImages(emptyDraft, [file('one')], 0, 0).draft!;
  const restored = restoreDraft(sent, {...emptyDraft, text: 'Literal [Image #1]'});
  assert.equal(restored.text, '[Image #1] \n\nLiteral [Image #2]');
  assert.deepEqual(activeImages(restored), sent.images);
});

test('rejected pastes do not consume numbers, and replacing selected tokens frees space', () => {
  const one = file('x');
  const full = pasteImages(emptyDraft, Array<File>(MAX_PROMPT_IMAGES).fill(one), 0, 0).draft!;
  const limit = pasteImages(full, [one], full.text.length, full.text.length);
  assert.match(limit.warning!, /at most 8/);
  const next = pasteImages(full, [one], 0, '[Image #1] '.length).draft!;
  assert.equal(next.text, '[Image #9] ' + full.text.slice('[Image #1] '.length));

  const large = new File([new ArrayBuffer(MAX_PROMPT_IMAGE_BYTES - 1)], 'large.png');
  const draft: Draft = {text: '[Image #1]', images: [{number: 1, file: large}], lastImage: 1};
  assert.equal(pasteImages(draft, [one], 10, 10).warning, undefined);
  assert.match(pasteImages(draft, [one, one], 10, 10).warning!, /16 MiB/);
});

test('only recent inactive files survive for undo and an evicted number never binds to a new file', () => {
  const large = new File([new ArrayBuffer(MAX_PROMPT_IMAGE_BYTES)], 'large.png');
  const one = pasteImages(emptyDraft, [large], 0, 0).draft!;
  const two = pasteImages(changeDraftText(one, ''), [file('recent')], 0, 0).draft!;
  const cleared = changeDraftText(two, '');
  const undo = changeDraftText(cleared, '[Image #1] [Image #2]');
  assert.deepEqual(activeImages(undo), [two.images.find(image => image.number === 2)]);
  assert.equal(pasteImages(cleared, [file('next')], 0, 0).draft?.text, '[Image #3] ');
});

test('unreadable attachments fail before sending any portion of the draft', async () => {
  class UnreadableFile extends File {
    override async arrayBuffer(): Promise<ArrayBuffer> {
      throw new Error('Source disappeared');
    }
  }
  const draft = pasteImages(emptyDraft, [new UnreadableFile(['deleted'], 'deleted.png')], 0, 0).draft!;
  const result = await sendDraft('session', draft, 'queue', () => assert.fail('Must not send text without the requested PNG'));
  assert.equal(result.state, 'rejected');
  assert.match(result.state === 'rejected' ? result.message : '', /attachment could not be read/i);
});

test('a lost acknowledgement is unconfirmed and never replays the prompt with another mode', async () => {
  const png = Uint8Array.of(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a);
  const draft = pasteImages({...emptyDraft, text: 'Review this'}, [new File([png], 'diagram.png')], 11, 11).draft!;
  const dispatches: unknown[][] = [];
  const result = await sendDraft('session', draft, 'steer', async (...args) => {
    dispatches.push(args);
    throw new Error('Connection closed before a reply');
  });
  assert.deepEqual(result, {state: 'unconfirmed', message: 'Connection closed before a reply'});
  assert.deepEqual(dispatches, [['session', draft.text, [png], 'steer']]);
});
