import type {OmguiApi, PromptFile, SendOutcome} from '../shared/api';
import {parseSend} from '../shared/ipc';
import type {BusySendMode} from '../shared/preferences';
import {MAX_PROMPT_IMAGES, MAX_PROMPT_IMAGE_BYTES} from '../shared/promptImages';
import {
  hasPngSignature, MAX_PROMPT_FILES, MAX_PROMPT_FILE_BYTES, PNG_SIGNATURE, validatePromptFileName,
} from '../shared/promptFiles';

export type DraftImage = {number: number; file: File};
export type DraftFile = {id: number; file: File};

export interface Draft {
  text: string;
  // Retain recent inactive bindings for native undo without reusing evicted numbers.
  images: DraftImage[];
  lastImage: number;
  files: DraftFile[];
  lastFile: number;
}

export const emptyDraft: Draft = {text: '', images: [], lastImage: 0, files: [], lastFile: 0};

export function hasDraftContent(draft: Draft): boolean {
  return Boolean(draft.text.trim() || draft.files.length);
}

export function unavailableOmpSessionCommand(text: string): string | undefined {
  return /^\s*(\/(?:resume|branch))(?=\s|$)/.exec(text)?.[1];
}

export async function isPngFile(file: File): Promise<boolean> {
  if (file.size < PNG_SIGNATURE.length) return false;
  try {
    const header = new Uint8Array(await file.slice(0, PNG_SIGNATURE.length).arrayBuffer());
    return hasPngSignature(header);
  } catch {
    return false;
  }
}

export const imageTokenSource = String.raw`\[Image #([0-9]+)\]`;
const imagePattern = new RegExp(imageTokenSource, 'g');
export const imageNumber = (digits: string) => {
  const number = Number(digits);
  return number <= 0xffffffff ? number : undefined;
};
export const imageColor = (number: number) => Math.max(0, number - 1) % 5 + 1;
const imageToken = (number: number) => `[Image #${number}]`;

export function* imageTokens(text: string) {
  for (const match of text.matchAll(imagePattern)) {
    const number = imageNumber(match[1]);
    if (number !== undefined) yield {number, digits: match[1], token: match[0], start: match.index};
  }
}

// The bridge sends buffers in first-reference order. Repeated tokens share a file.
export function activeImages({text, images}: Pick<Draft, 'text' | 'images'>) {
  if (!images.length) return images;
  const active: DraftImage[] = [];
  for (const {number, digits} of imageTokens(text)) {
    if (digits !== String(number)) continue;
    const binding = images.find(image => image.number === number);
    if (binding && !active.includes(binding)) active.push(binding);
  }
  return active;
}

function occupiedNumbers({text, images}: Draft) {
  const used = new Set<number>();
  for (const image of images) used.add(image.number);
  for (const token of imageTokens(text)) used.add(token.number);
  return used;
}

function retainImages(previous: Draft, draft: Draft, active = activeImages(draft)): Draft {
  if (active.length === draft.images.length) return draft;
  const recent = activeImages(previous).filter(image => !active.includes(image) && draft.images.includes(image));
  const ordered = recent.length ? [...draft.images.filter(image => !recent.includes(image)), ...recent] : draft.images;
  let count = 0, bytes = 0;
  let evicted: Set<DraftImage> | undefined;
  for (let index = ordered.length - 1; index >= 0; index--) {
    const image = ordered[index];
    if (active.includes(image)) continue;
    if (count === MAX_PROMPT_IMAGES || bytes + image.file.size > MAX_PROMPT_IMAGE_BYTES) {
      (evicted ??= new Set()).add(image);
      continue;
    }
    count++;
    bytes += image.file.size;
  }
  const images = evicted ? ordered.filter(image => !evicted.has(image)) : ordered;
  return images === draft.images ? draft : {...draft, images};
}

export function changeDraftText(draft: Draft, text: string) {
  return retainImages(draft, {...draft, text});
}

function imageLimit(images: DraftImage[]) {
  if (images.length > MAX_PROMPT_IMAGES) return `Attach at most ${MAX_PROMPT_IMAGES} PNG images per message.`;
  if (images.reduce((size, {file}) => size + file.size, 0) > MAX_PROMPT_IMAGE_BYTES) {
    return `Pasted images must total at most ${MAX_PROMPT_IMAGE_BYTES / 1024 ** 2} MiB.`;
  }
}

function fileLimit(files: DraftFile[]) {
  if (files.length > MAX_PROMPT_FILES) return `Attach at most ${MAX_PROMPT_FILES} files per message.`;
  if (files.reduce((size, {file}) => size + file.size, 0) > MAX_PROMPT_FILE_BYTES) {
    return `Attached files must total at most ${MAX_PROMPT_FILE_BYTES / 1024 ** 2} MiB.`;
  }
  for (const {file} of files) {
    const error = validatePromptFileName(file.name);
    if (error) return `${file.name || 'Unnamed file'}: ${error}`;
  }
}

export function addFiles(draft: Draft, files: File[]) {
  if (!files.length) return {draft};
  const used = new Set(draft.files.map(entry => entry.id));
  let id = draft.lastFile;
  const added = files.map(file => {
    do { id++; } while (used.has(id));
    return {id, file};
  });
  const combined = [...draft.files, ...added];
  const warning = fileLimit(combined);
  if (warning) return {warning};
  return {draft: {...draft, files: combined, lastFile: id}};
}

export function removeFile(draft: Draft, id: number): Draft {
  const files = draft.files.filter(entry => entry.id !== id);
  return files.length === draft.files.length ? draft : {...draft, files};
}

export function pasteImages(draft: Draft, files: File[], start: number, end: number) {
  const used = occupiedNumbers(draft);
  let number = draft.lastImage;
  const added = files.map(file => {
    do { number++; } while (used.has(number));
    return {number, file};
  });
  // Like Rust, separate a token from the preceding word when inserting at a
  // bare caret, and leave a trailing space for the next word.
  const prefix = start === end && start > 0 && !/\s/u.test(draft.text[start - 1]) ? ' ' : '';
  const inserted = `${prefix}${added.map(image => imageToken(image.number)).join(' ')} `;
  const next = {
    ...draft,
    text: draft.text.slice(0, start) + inserted + draft.text.slice(end),
    images: [...draft.images, ...added],
    lastImage: number,
  };
  const active = activeImages(next);
  const warning = imageLimit(active);
  if (warning) return {warning};
  return {draft: retainImages(draft, next, active), inserted};
}

// One native editing operation removes every copy of the token and maps the
// old selection through the deleted ranges.
export function removeImage(text: string, number: number, anchor: number, focus: number) {
  const token = imageToken(number);
  const start = text.indexOf(token);
  if (start === -1) return;
  let end = start, inserted = '', selectionStart = anchor, selectionEnd = focus;
  for (let at = start; at !== -1; at = text.indexOf(token, end)) {
    inserted += text.slice(end, at);
    end = at + token.length + Number(text[at + token.length] === ' ');
    selectionStart -= Math.min(Math.max(0, anchor - at), end - at);
    selectionEnd -= Math.min(Math.max(0, focus - at), end - at);
  }
  return {start, end, inserted, selectionStart, selectionEnd};
}

// Typing can continue while a send is in flight. Restore both drafts on failure.
export function restoreDraft(sent: Draft, unsent?: Draft): Draft {
  if (!unsent || sent === unsent) return sent;
  const sentNumbers = occupiedNumbers(sent);
  const newNumbers = occupiedNumbers(unsent);
  const bound = new Set([...sent.images, ...unsent.images].map(image => image.number));
  let number = Math.max(sent.lastImage, unsent.lastImage);
  const renamed = new Map<number, number>();
  for (const n of newNumbers) {
    if (!sentNumbers.has(n) || !bound.has(n)) continue;
    do { number++; } while (sentNumbers.has(number) || newNumbers.has(number));
    renamed.set(n, number);
  }
  const text = renamed.size ? unsent.text.replace(imagePattern, (token, digits: string) => {
    const n = Number(digits);
    const replacement = renamed.get(n);
    return replacement === undefined || digits !== String(n) ? token : imageToken(replacement);
  }) : unsent.text;
  const images = renamed.size ? unsent.images.map(image => {
    const replacement = renamed.get(image.number);
    return replacement === undefined ? image : {...image, number: replacement};
  }) : unsent.images;
  const sentFileIds = new Set(sent.files.map(file => file.id));
  let fileId = Math.max(sent.lastFile, unsent.lastFile);
  const unsentFiles = unsent.files.map(entry => {
    if (!sentFileIds.has(entry.id)) return entry;
    do { fileId++; } while (sentFileIds.has(fileId));
    sentFileIds.add(fileId);
    return {...entry, id: fileId};
  });
  return retainImages(emptyDraft, {
    text: sent.text && text ? `${sent.text}\n\n${text}` : sent.text || text,
    images: !sent.images.length ? images : !images.length ? sent.images : [...sent.images, ...images],
    lastImage: number,
    files: !sent.files.length ? unsentFiles : !unsentFiles.length ? sent.files : [...sent.files, ...unsentFiles],
    lastFile: fileId,
  });
}

export async function sendDraft(session: string, draft: Draft, mode?: BusySendMode, turn?: string,
  send: OmguiApi['send'] = (...args) => window.omgui.send(...args)): Promise<SendOutcome> {
  if (session.startsWith('peer:') && (draft.files.length || activeImages(draft).length)) {
    return {state: 'rejected', message: 'File attachments are only supported in local sessions.'};
  }
  const active = activeImages(draft);
  let images: Uint8Array[] | undefined;
  if (active.length) {
    const warning = imageLimit(active);
    if (warning) return {state: 'rejected', message: warning};
    try {
      images = await Promise.all(active.map(async ({file}) => new Uint8Array(await file.arrayBuffer())));
    } catch {
      return {state: 'rejected', message: 'A PNG attachment could not be read. Remove it or attach it again.'};
    }
  }
  let files: PromptFile[] | undefined;
  if (draft.files.length) {
    const warning = fileLimit(draft.files);
    if (warning) return {state: 'rejected', message: warning};
    try {
      files = await Promise.all(draft.files.map(async ({file}) => ({
        name: file.name,
        bytes: new Uint8Array(await file.arrayBuffer()),
      })));
    } catch {
      return {state: 'rejected', message: 'An attached file could not be read. Remove it or attach it again.'};
    }
  }
  let args: Parameters<OmguiApi['send']>;
  try {
    args = parseSend([session, draft.text, images, mode, files, turn]);
  } catch (error) {
    return {state: 'rejected', message: (error as TypeError).message};
  }
  try {
    return await send(...args);
  } catch (error) {
    // Losing the response is not proof that the session never received the prompt.
    return {state: 'unconfirmed', message: error instanceof Error && error.message
      ? error.message : 'The desktop service did not confirm the send.'};
  }
}
