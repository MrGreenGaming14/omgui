import assert from 'node:assert/strict';
import {test} from 'node:test';
import {
  activeImages, addFiles, changeDraftText, emptyDraft, hasDraftContent, isPngFile, pasteImages,
  removeFile, removeImage, restoreDraft, sendDraft, unavailableOmpSessionCommand, type Draft,
} from './promptDraft';
import {MAX_PROMPT_IMAGES, MAX_PROMPT_IMAGE_BYTES} from '../shared/promptImages';
import {describePromptFileType, MAX_PROMPT_FILES, MAX_PROMPT_FILE_BYTES} from '../shared/promptFiles';

const file = (name: string) => new File([name], `${name}.png`, {type: 'image/png'});
const sizedFile = (name: string, size: number) => Object.defineProperty(new File([], name), 'size', {value: size});

test('unavailable OMP session commands match the first complete token, including with arguments', () => {
  assert.equal(unavailableOmpSessionCommand('/resume'), '/resume');
  assert.equal(unavailableOmpSessionCommand(' \t/resume missing-id'), '/resume');
  assert.equal(unavailableOmpSessionCommand('/branch'), '/branch');
  assert.equal(unavailableOmpSessionCommand('/branch\tname'), '/branch');
  for (const prompt of ['Explain /resume', '/branching', '/resume.md', '/branches/2026', '/rename']) {
    assert.equal(unavailableOmpSessionCommand(prompt), undefined, prompt);
  }
});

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
  const sent = {text: 'Earlier [Image #1] and literal [Image #3]', images: [{number: 1, file: first}], lastImage: 1, files: [], lastFile: 0};
  const unsent = {text: '[Image #1] Later [Image #1] [Image #2] [Image #3]', images: [{number: 1, file: second}], lastImage: 1, files: [], lastFile: 0};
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

  const large = sizedFile('large.png', MAX_PROMPT_IMAGE_BYTES - 1);
  const draft: Draft = {text: '[Image #1]', images: [{number: 1, file: large}], lastImage: 1, files: [], lastFile: 0};
  assert.equal(pasteImages(draft, [one], 10, 10).warning, undefined);
  assert.match(pasteImages(draft, [one, one], 10, 10).warning!, /16 MiB/);
});

test('only recent inactive files survive for undo and an evicted number never binds to a new file', () => {
  const large = sizedFile('large.png', MAX_PROMPT_IMAGE_BYTES);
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
  const result = await sendDraft('session', draft, 'queue', undefined, () => assert.fail('Must not send text without the requested PNG'));
  assert.equal(result.state, 'rejected');
  assert.match(result.state === 'rejected' ? result.message : '', /attachment could not be read/i);
});

test('a lost acknowledgement is unconfirmed and never replays the prompt with another mode', async () => {
  const png = Uint8Array.of(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a);
  const draft = pasteImages({...emptyDraft, text: 'Review this'}, [new File([png], 'diagram.png')], 11, 11).draft!;
  const dispatches: unknown[][] = [];
  const result = await sendDraft('session', draft, 'steer', '42', async (...args) => {
    dispatches.push(args);
    throw new Error('Connection closed before a reply');
  });
  assert.deepEqual(result, {state: 'unconfirmed', message: 'Connection closed before a reply'});
  assert.deepEqual(dispatches, [['session', draft.text, [png], 'steer', undefined, '42']]);
});

test('PNG detection inspects actual file bytes and ignores spoofed or empty MIME types', async () => {
  const pngBytes = Uint8Array.of(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a);
  const realPngNoMime = new File([pngBytes], 'capture.bin', {type: ''});
  const spoofedPng = new File(['not actually a png'], 'evil.png', {type: 'image/png'});
  assert.equal(await isPngFile(realPngNoMime), true);
  assert.equal(await isPngFile(spoofedPng), false);
});

test('addFiles and removeFile support text, extensionless code, Office, .xslx normalization, and enforce limits', () => {
  const txt = new File(['hello'], 'notes.txt', {type: 'text/plain'});
  const makefile = new File(['all:\n\techo hi\n'], 'Makefile', {type: ''});
  const ppt = new File([Uint8Array.of(0xd0, 0xcf, 0x11, 0xe0)], 'deck.ppt');
  const pptx = new File([Uint8Array.of(0x50, 0x4b, 0x03, 0x04)], 'slides.pptx');
  const docx = new File([Uint8Array.of(0x50, 0x4b, 0x03, 0x04)], 'spec.docx');
  const xlsx = new File([Uint8Array.of(0x50, 0x4b, 0x03, 0x04)], 'model.xlsx');
  const xslx = new File([Uint8Array.of(0x50, 0x4b, 0x03, 0x04)], 'budget.xslx');
  const pdf = new File(['%PDF-1.7'], 'paper.pdf');

  assert.equal(describePromptFileType('budget.xslx'), 'Excel spreadsheet (.xlsx)');
  assert.equal(describePromptFileType('deck.ppt'), 'Legacy PowerPoint (.ppt)');
  assert.equal(describePromptFileType('Makefile'), 'Code / text');

  const added = addFiles(emptyDraft, [txt, makefile, ppt, pptx, docx, xlsx, xslx, pdf]);
  assert.equal(added.warning, undefined);
  assert.equal(added.draft?.files.length, 8);
  assert.equal(hasDraftContent(added.draft!), true);

  const removed = removeFile(added.draft!, added.draft!.files[0].id);
  assert.equal(removed.files.length, 7);

  const unsafe = addFiles(removed, [new File(['x'], 'CON.txt')]);
  assert.match(unsafe.warning!, /reserved system device name/);

  const tooMany = addFiles(emptyDraft, Array.from({length: MAX_PROMPT_FILES + 1}, (_, i) => new File(['a'], `f${i}.txt`)));
  assert.match(tooMany.warning!, /at most 16 files/);

  const tooBig = addFiles(emptyDraft, [sizedFile('huge.pdf', MAX_PROMPT_FILE_BYTES + 1)]);
  assert.match(tooBig.warning!, /32 MiB/);
});

test('restoreDraft preserves attached files across queued edits and rejections without ID collisions', () => {
  const sentFile = new File(['first'], 'notes.txt');
  const newerFile = new File(['second'], 'Makefile');
  const sent = addFiles(pasteImages(emptyDraft, [file('one')], 0, 0).draft!, [sentFile]).draft!;
  const unsent = addFiles({...emptyDraft, text: 'More text'}, [newerFile]).draft!;
  const restored = restoreDraft(sent, unsent);
  assert.equal(restored.files.length, 2);
  assert.deepEqual(restored.files.map(entry => entry.file), [sentFile, newerFile]);
  assert.notEqual(restored.files[0].id, restored.files[1].id);
});

test('sendDraft rejects nonlocal peer sessions, rejects unreadable files, and sends mixed PNG + files', async () => {
  const png = Uint8Array.of(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a);
  const doc = new File(['hello'], 'notes.txt');
  const mixed = addFiles(pasteImages({...emptyDraft, text: 'Review'}, [new File([png], 'shot.png')], 6, 6).draft!, [doc]).draft!;

  const nonlocal = await sendDraft('peer:node-a:session-1', mixed, 'queue', undefined, () => assert.fail('Must not send files to remote peer'));
  assert.deepEqual(nonlocal, {state: 'rejected', message: 'File attachments are only supported in local sessions.'});

  class UnreadableFile extends File {
    override async arrayBuffer(): Promise<ArrayBuffer> {
      throw new Error('Disappeared');
    }
  }
  const unreadableDraft = addFiles(emptyDraft, [new UnreadableFile(['x'], 'missing.docx')]).draft!;
  const unreadableOutcome = await sendDraft('local-session', unreadableDraft, 'queue', undefined, () => assert.fail('Must not send without file bytes'));
  assert.equal(unreadableOutcome.state, 'rejected');
  assert.match(unreadableOutcome.state === 'rejected' ? unreadableOutcome.message : '', /attached file could not be read/i);

  const dispatches: unknown[][] = [];
  const accepted = await sendDraft('local-session', mixed, 'queue', undefined, async (...args) => {
    dispatches.push(args);
    return {state: 'accepted'};
  });
  assert.deepEqual(accepted, {state: 'accepted'});
  assert.deepEqual(dispatches, [['local-session', mixed.text, [png], 'queue', [{name: 'notes.txt', bytes: new TextEncoder().encode('hello')}]]]);
});
