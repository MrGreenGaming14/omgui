import {createOmguiBridge, createSessionChangesBridge} from '../shared/bridge';
import type {OmguiApi} from '../shared/api';
import {allowsDetachedGesture} from '../../features/tiling/shared/detachedGesture';
import {bridgeRequests, requests} from '../shared/ipc';
import type {NotesCloseAnswer} from '../../features/notes/shared/notes';
import {createStore, rpc, sessionChanges} from './connection';
import {createNotesUnloadGuard} from '../../features/notes/renderer/notesUnload';

type ChangesIpc = Parameters<typeof createSessionChangesBridge>[0];
type ChangesListener = Parameters<ChangesIpc['on']>[1];

export interface ProjectChoice {
  readonly id: number;
  readonly projects: readonly string[];
  resolve(project: string | null): void;
}

export const projectChoice = createStore<ProjectChoice | null>(null);

const LAYOUT_KEY = 'omgui:web:layout';
const notes = createNotesUnloadGuard(() => location.reload());
const popups = new Set<{tile: string; popup: Window}>();
let popupCount = 0;
let choiceCount = 0;

async function chooseProject(): Promise<string | null> {
  const listed = await rpc(requests.listNoteProjects.channel, []);
  const projects = Array.isArray(listed) ? listed.filter(project => typeof project === 'string') : [];
  projectChoice.get()?.resolve(null);
  return new Promise(resolve => projectChoice.set({id: ++choiceCount, projects, resolve(project) {
    projectChoice.set(null);
    resolve(project);
  }}));
}

async function copyFullOutput(args: unknown[]): Promise<{status: 'copied' | 'unavailable'}> {
  const text = rpc(requests.copyFullOutput.channel, args);
  try {
    await navigator.clipboard.write([new ClipboardItem({'text/plain': text.then(value => {
      if (typeof value !== 'string') throw new Error('Full output is unavailable.');
      return new Blob([value], {type: 'text/plain'});
    })})]);
    return {status: 'copied'};
  } catch (error) {
    if (await text.catch(() => undefined) === null) return {status: 'unavailable'};
    throw error;
  }
}

async function invoke(channel: string, ...args: unknown[]): Promise<unknown> {
  switch (channel) {
    case requests.loadLayout.channel: {
      const saved = localStorage.getItem(LAYOUT_KEY);
      return saved === null ? null : JSON.parse(saved);
    }
    case requests.saveLayout.channel:
      localStorage.setItem(LAYOUT_KEY, JSON.stringify(args[0]));
      return;
    case requests.answerNotesClose.channel:
      return notes.answer(args[0] as number, args[1] as NotesCloseAnswer);
    case requests.copyFullOutput.channel:
      return copyFullOutput(args);
    case requests.startSession.channel:
      if (args.length < 3) {
        const project = await chooseProject();
        if (project === null) return {status: 'canceled'};
        return rpc(channel, [args[0], args[1], project]);
      }
  }
  return rpc(channel, args);
}

function sendSync(channel: string, tile: unknown): string {
  if (channel !== bridgeRequests.authorizeTileWindow.channel) throw new Error('This action is only available in the desktop app.');
  const name = `omgui-tile-${Date.now().toString(36)}-${++popupCount}`;
  queueMicrotask(() => {
    const popup = window.open('', name);
    if (popup && !popup.closed) popups.add({tile: String(tile), popup});
  });
  return name;
}

function detachedGesture(action: string): boolean {
  for (const entry of popups) {
    if (entry.popup.closed) popups.delete(entry);
    else if (allowsDetachedGesture(entry.tile, action) && entry.popup.document.hasFocus() &&
        entry.popup.navigator.userActivation.isActive) return true;
  }
  return false;
}

const changesIpc: ChangesIpc = {
  invoke,
  on(_channel: string, listener: ChangesListener) {
    sessionChanges.add(message => listener(null as never, message));
  },
  removeListener() {
    sessionChanges.clear();
  },
};

const api: OmguiApi = {
  ...createOmguiBridge({invoke, sendSync}, () => navigator.userActivation.isActive, detachedGesture),
  watchSessionChanges: createSessionChangesBridge(changesIpc),
  onNotesCloseRequested: notes.subscribe,
};
Object.defineProperty(window, 'omgui', {value: api});

addEventListener('beforeunload', notes.request);
addEventListener('beforeunload', notes.decide);
addEventListener('pageshow', event => { if (event.persisted) notes.restore(); });
