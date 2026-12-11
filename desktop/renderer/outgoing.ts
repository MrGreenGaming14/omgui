import type {Transcript} from '../shared/api';
import {describePromptFileType} from '../shared/promptFiles';
import type {Draft} from './promptDraft';

type Messages = Transcript['messages'];
export interface Outgoing {
  message: Messages[number];
  start: number;
  queueId?: string;
  accepted?: boolean;
}

// The queue is a transient suffix, not journal history. Repeated prompts must
// never match an earlier user row, even if it has exactly the same text.
export function outgoingMessage(draft: Draft, messages?: Messages): Outgoing {
  let start = messages?.length ?? 0;
  if (messages) while (start && messages[start - 1].role === 'queued') start--;
  const message: Messages[number] = {id: `sending:${crypto.randomUUID()}`, role: 'sending', text: draft.text};
  if (draft.files.length) message.files = draft.files.map(({file}) => ({
    name: file.name, bytes: file.size, kind: describePromptFileType(file.name),
  }));
  return {message, start};
}

// A journal update and its delivery receipt can arrive in either order.
// Assign each echo once, in submission order. Keep the pending appearance
// until acceptance, then bridge any remaining delay with a normal user row.
export function reconcileOutgoing(messages: Messages, outgoing: Outgoing[]) {
  let result: Messages | undefined;
  let next = 0;
  let settled = 0;
  for (const item of outgoing) {
    const {message, queueId, accepted} = item;
    let queueIndex = -1;
    for (let i = messages.length - 1; i >= 0 && messages[i].role === 'queued'; i--) {
      const row = messages[i];
      if (queueId ? row.id === queueId : row.text === message.text && !outgoing.some(other => other.queueId === row.id)) {
        queueIndex = i;
        break;
      }
    }
    if (queueIndex >= 0) {
      if (accepted) (result ??= messages.slice())[queueIndex] = {...message, role: 'user'};
      continue;
    }
    let index = Math.max(item.start, next);
    while (index < messages.length) {
      const row = messages[index];
      if (row.role === 'user' && row.text === message.text) break;
      index++;
    }
    if (index < messages.length) {
      next = index + 1;
      if (accepted) { settled++; continue; }
      (result ??= messages.slice())[index] = message;
    } else {
      const row = accepted ? {...message, role: 'user'} : queueId ? {...message, role: 'queued', id: queueId} : message;
      (result ??= messages.slice()).push(row);
    }
  }
  return {messages: result ?? messages, complete: settled === outgoing.length};
}
