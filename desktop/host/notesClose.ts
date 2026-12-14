import type {NotesCloseAnswer} from '../shared/notes';

type CloseIntent = 'close' | 'quit' | 'restore';

export function createNotesCloseGate() {
  let nextId = 0;
  let ready = false;
  let pending: {id: number; intent: CloseIntent} | undefined;
  return {
    setReady(value: boolean) {
      ready = value;
      if (value) return false;
      const interrupted = pending !== undefined;
      pending = undefined;
      return interrupted;
    },
    request(intent: CloseIntent, send: (id: number) => void) {
      if (!ready) return false;
      if (pending) {
        if (intent === 'restore') return false;
        if (intent === 'quit') pending.intent = intent;
      } else {
        pending = {id: ++nextId, intent};
        send(pending.id);
      }
      return true;
    },
    answer(id: number, answer: NotesCloseAnswer) {
      if (pending?.id !== id) return undefined;
      if (answer === 'prompt') return answer;
      const {intent} = pending;
      pending = undefined;
      return answer === 'allow' ? intent : answer;
    },
  };
}
