import assert from 'node:assert/strict';
import {test} from 'node:test';
import {createDraftStore} from './draftStore';
import {activeImages, addFiles, changeDraftText, emptyDraft, hasDraftContent, pasteImages} from './promptDraft';

const text = (value: string) => changeDraftText(emptyDraft, value);
const file = (name: string) => new File([name], `${name}.png`, {type: 'image/png'});

test('draft edits and image warnings notify only their own session', () => {
  const store = createDraftStore();
  const other = store.getSnapshot('other');
  const snapshots: Array<[string, string | undefined]> = [];
  const stop = store.subscribe('current', () => {
    const {draft, error} = store.getSnapshot('current');
    snapshots.push([draft.text, error]);
  });
  store.subscribe('other', () => assert.fail('An unrelated composer was notified'));

  const draft = text('typed');
  store.setDraft('current', draft);
  store.setError('current', 'Too many images');
  const warned = store.getSnapshot('current');
  store.setDraft('current', draft);
  store.setError('current', warned.error);
  assert.equal(store.getSnapshot('current'), warned);
  assert.equal(store.getSnapshot('other'), other);
  assert.deepEqual(snapshots, [['typed', undefined], ['typed', 'Too many images']]);

  stop();
  let resubscribed = 0;
  store.subscribe('current', () => resubscribed++);
  stop();
  store.clear('current');
  assert.equal(resubscribed, 1);
  assert.equal(snapshots.length, 2);
  assert.equal(store.getSnapshot('current'), other);
});

test('send and queue restoration preserve newer text and its image bindings', () => {
  const store = createDraftStore();
  const sentImage = file('sent');
  const newImage = file('new');
  const sent = pasteImages(text('sent'), [sentImage], 4, 4).draft!;
  const newer = pasteImages(text('newer'), [newImage], 5, 5).draft!;
  store.setDraft('session', sent);
  store.take('session', sent);
  assert.equal(store.getSnapshot('session').draft, emptyDraft);
  store.setDraft('session', newer);
  store.take('session', sent);
  assert.equal(store.getSnapshot('session').draft, newer);
  store.restore('session', sent);
  const restored = store.getSnapshot('session').draft;
  assert.equal(restored.text, 'sent [Image #1] \n\nnewer [Image #2] ');
  assert.deepEqual(activeImages(restored).map(({file}) => file), [sentImage, newImage]);
});

test('clearing visible text retains image bindings for native undo after navigation', () => {
  const store = createDraftStore();
  const image = file('undo');
  const attached = pasteImages(emptyDraft, [image], 0, 0).draft!;
  store.setDraft('first', attached);
  store.setDraft('first', changeDraftText(attached, ''));
  store.setDraft('second', text('another conversation'));
  const restored = changeDraftText(store.getSnapshot('first').draft, attached.text);
  assert.deepEqual(activeImages(restored).map(({file}) => file), [image]);
});

test('a late queue rejection preserves an image reachable only by redo in the original session', () => {
  const store = createDraftStore();
  const queued = text('queued');
  store.setDraft('first', queued);
  store.take('first', queued);
  const image = file('after-queue');
  const attached = pasteImages(emptyDraft, [image], 0, 0).draft!;
  store.setDraft('first', attached);
  store.setDraft('first', changeDraftText(attached, ''));
  const other = pasteImages(emptyDraft, [file('other')], 0, 0).draft!;
  store.setDraft('second', other);

  store.restore('first', queued);
  const restored = store.getSnapshot('first').draft;
  assert.equal(restored.text, queued.text);
  assert.deepEqual(activeImages(restored), []);
  const redone = changeDraftText(restored, `${restored.text}\n${attached.text}`);
  assert.equal(activeImages(redone)[0]?.file, image);
  assert.equal(store.getSnapshot('second').draft, other);
});

test('a file-only launch draft can move to a conversation, send, and be restored', () => {
  const store = createDraftStore();
  const notes = new File(['notes'], 'notes.txt');
  const draft = addFiles(emptyDraft, [notes]).draft!;
  store.setDraft(null, draft);
  assert.equal(hasDraftContent(store.getSnapshot(null).draft), true);
  store.moveNewDraft('session', draft, true);
  assert.equal(store.getSnapshot(null).draft, emptyDraft);
  const submitted = store.getSnapshot('session').draft;
  assert.deepEqual(submitted.files.map(({file}) => file), [notes]);
  store.take('session', submitted);
  assert.equal(store.getSnapshot('session').draft, emptyDraft);
  store.restore('session', submitted);
  assert.deepEqual(store.getSnapshot('session').draft.files.map(({file}) => file), [notes]);
});

test('late launches transfer unchanged drafts but leave a newly edited launch draft behind', () => {
  const store = createDraftStore();
  const initial = text('initial');
  const newer = text('typed while starting');
  store.setDraft(null, initial);
  store.setDraft(null, newer);
  store.moveNewDraft('first', initial, false);
  assert.equal(store.getSnapshot(null).draft, newer);
  assert.equal(store.getSnapshot('first').draft, emptyDraft);

  const destinationOnMove: string[] = [];
  store.subscribe(null, () => destinationOnMove.push(store.getSnapshot('second').draft.text));
  store.moveNewDraft('second', initial, true);
  assert.equal(store.getSnapshot(null).draft, emptyDraft);
  assert.equal(store.getSnapshot('second').draft, newer);
  assert.deepEqual(destinationOnMove, [newer.text]);

  const unchanged = createDraftStore();
  unchanged.setDraft(null, initial);
  unchanged.moveNewDraft('first', initial, false);
  assert.equal(unchanged.getSnapshot(null).draft, emptyDraft);
  assert.equal(unchanged.getSnapshot('first').draft, initial);
});
