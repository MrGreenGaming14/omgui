import type {NotesCloseAnswer} from '../../shared/notes';

export function createNotesUnloadGuard(reload: () => void) {
  let listener: ((id: number) => void) | undefined;
  let nextId = 0;
  let pending: {id: number; answer?: NotesCloseAnswer; decided: boolean} | undefined;
  return {
    subscribe(next: (id: number) => void): () => void {
      if (typeof next !== 'function' || listener) throw new TypeError('Expected one notes close listener');
      listener = next;
      return () => {
        if (listener !== next) return;
        listener = undefined;
        pending = undefined;
      };
    },
    answer(id: number, answer: NotesCloseAnswer): void {
      if (pending?.id !== id) return;
      if (answer === 'cancel') pending = undefined;
      else if (answer === 'allow' && pending.decided) reload();
      else pending.answer = answer;
    },
    request(): void {
      if (!listener || pending) return;
      pending = {id: ++nextId, decided: false};
      listener(pending.id);
    },
    decide(event: Pick<Event, 'preventDefault'>): void {
      if (!pending) return;
      pending.decided = true;
      if (pending.answer !== 'allow') event.preventDefault();
    },
    restore(): void {
      if (pending?.answer === 'allow') reload();
    },
  };
}
