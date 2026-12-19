import {createStore, type WebClient} from './connection';

export interface ProjectChoice {
  readonly id: number;
  readonly projects: readonly string[];
  resolve(project: string | null): void;
}

export const projectChoice = createStore<ProjectChoice | null>(null);

const LAYOUT_KEY = 'omgui:web:layout';
interface WebChannels {
  requests: Record<'listNoteProjects' | 'copyFullOutput' | 'loadLayout' | 'saveLayout' | 'answerNotesClose' | 'startSession', {channel: string}>;
  bridgeRequests: {authorizeTileWindow: {channel: string}};
}

interface WebActions<NotesCloseAnswer> extends WebChannels {
  allowsDetachedGesture(tile: string, action: string): boolean;
  answerNotesClose(id: number, answer: NotesCloseAnswer): void;
}

export function webActions<NotesCloseAnswer>({rpc}: WebClient, {requests, bridgeRequests, allowsDetachedGesture, answerNotesClose}: WebActions<NotesCloseAnswer>) {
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
        return answerNotesClose(args[0] as number, args[1] as NotesCloseAnswer);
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

  return {invoke, sendSync, detachedGesture};
}
