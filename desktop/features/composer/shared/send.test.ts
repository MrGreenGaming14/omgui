import assert from 'node:assert/strict';
import {test} from 'node:test';
import {
  MAX_PROMPT_FILE_COUNT, MAX_PROMPT_FILE_BYTES, MAX_PROMPT_FILE_NAME_BYTES, MAX_PROMPT_IMAGE_COUNT, MAX_PROMPT_IMAGE_BYTES,
} from '../../../app/shared/attachments';
import {parseSend} from './wiring';

const session = 'session-id';

test('rejects invalid message text without trimming a valid draft', () => {
  for (const text of [null, {}, '', ' \t\n', 'a\0b', 'x'.repeat(65_537)]) {
    assert.throws(() => parseSend([session, text]), /Invalid message/);
  }
  assert.deepEqual(parseSend([session, '  code\n    here  ']), [session, '  code\n    here  ']);
});

const png = Uint8Array.of(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a);

test('accepts image-only and mixed prompts but not empty submissions', () => {
  assert.deepEqual(parseSend([session, '', [png]]), [session, '', [png]]);
  assert.deepEqual(parseSend([session, '  Hello\n', [png]]), [session, '  Hello\n', [png]]);
  assert.deepEqual(parseSend([session, 'Hello', undefined]), [session, 'Hello']);
  assert.throws(() => parseSend([session, ' \t', []]), /Invalid message/);
  for (const text of [null, 'a\0b', 'x'.repeat(65_537)]) {
    assert.throws(() => parseSend([session, text, [png]]), /Invalid message/);
  }
});

test('rejects paths and non-PNG byte values as prompt images', () => {
  for (const images of [null, png, '/tmp/image.png', ['/tmp/image.png'], [{ path: '/tmp/image.png' }],
    [Array.from(png)], [Uint8ClampedArray.from(png)], [png.subarray(0, -1)], [new Uint8Array(png.length)], Array(1)]) {
    assert.throws(() => parseSend([session, 'Hello', images]), /Invalid prompt image/);
  }
});

test('enforces both prompt image count and aggregate byte limits', () => {
  const images = Array<Uint8Array>(MAX_PROMPT_IMAGE_COUNT).fill(png);
  assert.equal(parseSend([session, '', images])[2]?.length, MAX_PROMPT_IMAGE_COUNT);
  assert.throws(() => parseSend([session, '', [...images, png]]), /at most/);

  const half = new Uint8Array(MAX_PROMPT_IMAGE_BYTES / 2);
  half.set(png);
  assert.equal(parseSend([session, '', [half, half]])[2]?.[1]?.byteLength, half.byteLength);
  assert.throws(() => parseSend([session, '', [half, half, png]]), /total size exceeds/);
});

test('only a steer can target a valid active journal turn', () => {
  const target = '18446744073709551615';
  const args = [session, 'Focus on the west beds', undefined, 'steer', undefined, target] as const;
  assert.deepEqual(parseSend(args), args);
  assert.throws(() => parseSend([session, 'Later', undefined, 'queue', undefined, target]), /steer turn ID/);
  for (const invalid of [42, '0', '042', `${target}0`, '/tmp/session-store']) {
    assert.throws(() => parseSend([...args.slice(0, -1), invalid]), /steer turn ID/);
  }
});

test('accepts valid file-only and mixed prompts while rejecting unsafe filenames, extra keys, and raw paths', () => {
  const txt = { name: 'notes.txt', bytes: new TextEncoder().encode('hello') };
  const emptyFile = { name: 'Makefile', bytes: new Uint8Array(0) };
  const ppt = { name: 'deck.ppt', bytes: Uint8Array.of(0xd0, 0xcf, 0x11, 0xe0) };
  const xslx = { name: 'sheet.xslx', bytes: Uint8Array.of(0x50, 0x4b, 0x03, 0x04) };
  assert.deepEqual(parseSend([session, '', undefined, undefined, [txt, emptyFile]]),
    [session, '', undefined, undefined, [txt, emptyFile]]);
  assert.deepEqual(parseSend([session, 'Review', [png], 'steer', [ppt, xslx]]),
    [session, 'Review', [png], 'steer', [ppt, xslx]]);

  assert.throws(() => parseSend([session, ' \t', undefined, undefined, []]), /Invalid message/);

  for (const invalid of [
    null,
    '/tmp/notes.txt',
    ['/tmp/notes.txt'],
    [{ name: 'notes.txt', bytes: txt.bytes, path: '/tmp/notes.txt' }],
    [{ name: 'notes.txt', bytes: txt.bytes, mime: 'text/plain' }],
    [{ name: 'notes.txt', bytes: Array.from(txt.bytes) }],
    [{ name: 'notes.txt', bytes: Uint8ClampedArray.from(txt.bytes) }],
  ]) {
    assert.throws(() => parseSend([session, 'Hello', undefined, undefined, invalid]), /Invalid prompt file/);
  }
  assert.throws(
    () => parseSend([session, 'Hello', undefined, undefined,
      [{ name: 'notes.txt', bytes: Uint8Array.of(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a) }]]),
    /Send PNG attachments as images/,
  );

  for (const badName of [
    '', '.', '..', 'notes.', ' lead.txt', 'trail.txt ',
    'sub/notes.txt', 'sub\\notes.txt', 'C:notes.txt', 'notes.txt:stream',
    'bad<file>.txt', 'bad|file.txt', 'bad"file.txt', 'bad?file.txt', 'bad*file.txt',
    'CON', 'con.txt', 'NUL.docx', 'PRN.ppt', 'aux.xlsx', 'COM1', 'lpt9.pdf',
    'line\nbreak.txt', 'nul\0.txt', '\u202Etxt.exe', 'a'.repeat(MAX_PROMPT_FILE_NAME_BYTES + 1),
  ]) {
    assert.throws(
      () => parseSend([session, 'Hello', undefined, undefined, [{ name: badName, bytes: txt.bytes }]]),
      /Invalid prompt file name/,
    );
  }
});

test('enforces prompt file count and aggregate byte limits', () => {
  const file = { name: 'notes.txt', bytes: Uint8Array.of(1, 2, 3) };
  const files = Array.from({ length: MAX_PROMPT_FILE_COUNT }, () => file);
  assert.equal(parseSend([session, '', undefined, undefined, files])[4]?.length, MAX_PROMPT_FILE_COUNT);
  assert.throws(() => parseSend([session, '', undefined, undefined, [...files, file]]), /at most 16 files/);

  const half = { name: 'part.bin', bytes: new Uint8Array(MAX_PROMPT_FILE_BYTES / 2) };
  assert.equal(parseSend([session, '', undefined, undefined, [half, half]])[4]?.[1]?.bytes.byteLength, half.bytes.byteLength);
  assert.throws(() => parseSend([session, '', undefined, undefined, [half, half, file]]), /total size exceeds/);
});
