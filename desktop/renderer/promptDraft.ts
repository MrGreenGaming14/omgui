import {MAX_PROMPT_IMAGES, MAX_PROMPT_IMAGE_BYTES} from '../shared/promptImages';

export interface Draft {
  text: string;
  images: File[];
}

export const emptyDraft: Draft = {text: '', images: []};

export function pasteLimit(images: File[], added: File[]): string | undefined {
  if (images.length + added.length > MAX_PROMPT_IMAGES) return `Attach at most ${MAX_PROMPT_IMAGES} PNG images per message.`;
  const bytes = (files: File[]) => files.reduce((total, file) => total + file.size, 0);
  if (bytes(images) + bytes(added) > MAX_PROMPT_IMAGE_BYTES) return `Pasted images must total at most ${MAX_PROMPT_IMAGE_BYTES / 1024 ** 2} MiB.`;
}

// Typing can continue while a send is in flight. Restore both drafts on failure.
export function restoreDraft(sent: Draft, unsent?: Draft): Draft {
  if (!unsent) return sent;
  return {text: [sent.text, unsent.text].filter(Boolean).join('\n\n'), images: [...sent.images, ...unsent.images]};
}

export async function sendDraft(session: string, draft: Draft) {
  if (!draft.images.length) return window.omgui.send(session, draft.text);
  const images = await Promise.all(draft.images.map(async file => new Uint8Array(await file.arrayBuffer())));
  return window.omgui.send(session, draft.text, images);
}
