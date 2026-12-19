import {
  MAX_PROMPT_IMAGE_COUNT, hasPngSignature, MAX_PROMPT_IMAGE_BYTES, MAX_PROMPT_FILE_COUNT, validatePromptFileName,
  MAX_PROMPT_FILE_BYTES,
} from '../../../app/shared/attachments';
import type {PromptFile} from '../../../app/shared/api';
import {hasExactKeys} from '../../../app/shared/validation';
import {isNodeId} from '../../../app/shared/ipc';
import {parseSessionId} from '../../../app/shared/sessionId';
import type {ComposerApi} from './api';

const MAX_MESSAGE_LENGTH = 65_536;

function parsePromptImages(value: unknown): Uint8Array[] {
  if (!Array.isArray(value) || value.length > MAX_PROMPT_IMAGE_COUNT) {
    throw new TypeError(`Invalid prompt images: expected an array of at most ${MAX_PROMPT_IMAGE_COUNT} PNG images`);
  }
  let totalBytes = 0;
  for (const image of value) {
    if (!(image instanceof Uint8Array) || !ArrayBuffer.isView(image) || !hasPngSignature(image)) {
      throw new TypeError('Invalid prompt image: expected PNG bytes');
    }
    totalBytes += image.byteLength;
    if (totalBytes > MAX_PROMPT_IMAGE_BYTES) {
      throw new TypeError(`Invalid prompt images: total size exceeds ${MAX_PROMPT_IMAGE_BYTES} bytes`);
    }
  }
  return value;
}

function parsePromptFiles(value: unknown): PromptFile[] {
  if (!Array.isArray(value) || value.length > MAX_PROMPT_FILE_COUNT) {
    throw new TypeError(`Invalid prompt files: expected an array of at most ${MAX_PROMPT_FILE_COUNT} files`);
  }
  let totalBytes = 0;
  const parsed: PromptFile[] = [];
  for (const entry of value) {
    if (!hasExactKeys(entry, ['name', 'bytes'])) {
      throw new TypeError('Invalid prompt file: expected { name, bytes }');
    }
    const { name, bytes } = entry;
    const nameError = typeof name === 'string' ? validatePromptFileName(name) : 'Attached file name must be a string.';
    if (nameError) throw new TypeError(`Invalid prompt file name: ${nameError}`);
    if (!(bytes instanceof Uint8Array) || !ArrayBuffer.isView(bytes)) {
      throw new TypeError('Invalid prompt file: expected Uint8Array bytes');
    }
    if (hasPngSignature(bytes)) throw new TypeError('Send PNG attachments as images');
    totalBytes += bytes.byteLength;
    if (totalBytes > MAX_PROMPT_FILE_BYTES) {
      throw new TypeError(`Invalid prompt files: total size exceeds ${MAX_PROMPT_FILE_BYTES} bytes`);
    }
    parsed.push({ name: name as string, bytes });
  }
  return parsed;
}

export function parseSend(args: readonly unknown[]): Parameters<ComposerApi['send']> {
  if (args.length < 2 || args.length > 6) throw new TypeError('send expects 2 to 6 arguments');
  const [id, text, images, mode, files, turn] = args;
  if (mode !== undefined && mode !== 'queue' && mode !== 'steer') throw new TypeError('Invalid busy send mode');
  if (turn !== undefined && (mode !== 'steer' || !isNodeId(turn))) throw new TypeError('Invalid steer turn ID');
  const session = parseSessionId(id);
  const attachments = images === undefined ? undefined : parsePromptImages(images);
  const attachedFiles = files === undefined ? undefined : parsePromptFiles(files);
  if (typeof text !== 'string' || text.length > MAX_MESSAGE_LENGTH || text.includes('\0') ||
      (!attachments?.length && !attachedFiles?.length && !/\S/.test(text))) {
    throw new TypeError(`Invalid message: expected text of at most ${MAX_MESSAGE_LENGTH} characters without NUL, with nonblank text or at least one attachment`);
  }
  if (turn !== undefined) return [session, text, attachments, mode, attachedFiles, turn];
  if (attachedFiles !== undefined) return [session, text, attachments, mode, attachedFiles];
  if (mode !== undefined) return [session, text, attachments, mode];
  return attachments === undefined ? [session, text] : [session, text, attachments];
}
