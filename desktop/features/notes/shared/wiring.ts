import type {IpcRenderer, IpcRendererEvent} from 'electron';
import type {NotesApi, ProjectNote} from './api';

export function isNoteRevision(value: unknown): value is string {
  return typeof value === 'string' && value.length === 64 && !/[^0-9a-f]/.test(value);
}

export function parseProjectNote(value: unknown): ProjectNote {
  if (value !== null && typeof value === 'object' && Reflect.ownKeys(value).length === 3 &&
      Object.hasOwn(value, 'text') && Object.hasOwn(value, 'shared') && Object.hasOwn(value, 'revision')) {
    const {text, shared, revision} = value as Record<string, unknown>;
    if (typeof text === 'string' && !/[\uD800-\uDFFF]/u.test(text) && typeof shared === 'boolean' && isNoteRevision(revision)) {
      return {text, shared, revision};
    }
  }
  throw new TypeError('Invalid project note');
}

export const NOTES_CLOSE_CHANNEL = 'omgui:notesCloseRequested';

export function isNotesCloseId(id: unknown): id is number {
  return typeof id === 'number' && Number.isSafeInteger(id) && id > 0;
}

export function createNotesCloseBridge(ipc: Pick<IpcRenderer, 'on' | 'removeListener' | 'sendSync'>, channel: string): NotesApi['onNotesCloseRequested'] {
  let subscribed = false;
  return listener => {
    if (typeof listener !== 'function' || subscribed) throw new TypeError('Expected one notes close listener');
    function dispatch(_event: IpcRendererEvent, id: unknown) {
      if (isNotesCloseId(id)) listener(id);
    }
    ipc.on(NOTES_CLOSE_CHANNEL, dispatch);
    if (ipc.sendSync(channel, true) !== true) {
      ipc.removeListener(NOTES_CLOSE_CHANNEL, dispatch);
      throw new Error('Could not register notes close listener');
    }
    subscribed = true;
    let active = true;
    return () => {
      if (!active) return;
      active = false;
      subscribed = false;
      ipc.removeListener(NOTES_CLOSE_CHANNEL, dispatch);
      ipc.sendSync(request.channel, false);
    };
  };
}
