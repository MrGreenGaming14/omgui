import {useMemo, useSyncExternalStore} from 'react';
import type {JamAction, JamApi, JamSnapshot} from '../shared/jam';

type State = {detail: string | null; snapshot?: JamSnapshot; error?: string};
const empty: State = {detail: null};

// Board and Graph may be visible together or in detached panes. Share one read
// per session and stop polling as soon as its last pane leaves the screen.
const sessions = new Map<string, JamSession>();
export class JamSession {
  constructor(readonly id: string, private api: JamApi, private onIdle?: () => void) {}
  private listeners = new Set<() => void>();
  private state = empty;
  private generation = 0;
  private revision: string | null = null;
  private polling = false;
  private immediate?: Promise<void>;
  read = () => this.state;
  subscribe = (notify: () => void) => {
    this.listeners.add(notify);
    if (!this.polling) {
      this.polling = true;
      void this.poll();
    }
    return () => { this.listeners.delete(notify); };
  };
  private async poll() {
    while (this.listeners.size) {
      // Start the next poll from the accepted immediate read, not its old cursor.
      if (this.immediate) {
        await this.immediate;
      } else if (await this.load(this.revision, 25_000, this.generation)) {
        await new Promise<void>(resolve => setTimeout(resolve, 2_000));
      }
    }
    this.polling = false;
    this.onIdle?.();
  }
  private async load(revision: string | null, waitMs: number, generation: number) {
    let snapshot: JamSnapshot | null;
    try {
      snapshot = await this.api.jamSnapshot(this.id, revision, this.state.detail, waitMs);
    } catch (cause) {
      if (generation !== this.generation) return false;
      const error = cause instanceof Error ? cause.message : String(cause);
      if (error !== this.state.error) this.publish({...this.state, error});
      return true;
    }
    if (generation !== this.generation) return false;
    if (snapshot !== null) {
      this.revision = snapshot.revision;
      this.publish({detail: this.state.detail, snapshot});
    } else if (this.state.error !== undefined) {
      this.publish({detail: this.state.detail, snapshot: this.state.snapshot});
    }
    return false;
  }
  private publish(state: State) {
    this.state = state;
    this.notify();
  }
  private notify() {
    for (const notify of this.listeners) notify();
  }
  refresh = () => {
    const generation = ++this.generation;
    this.revision = null;
    const request = this.load(null, 0, generation).then(() => {
      if (generation === this.generation) this.immediate = undefined;
    });
    this.immediate = request;
    return request;
  };
  setDetail = async (detail: string | null) => {
    if (detail === this.state.detail) return;
    this.state = {...this.state, detail};
    const request = this.refresh();
    this.notify();
    await request;
  };
  act = async (action: JamAction) => {
    await this.api.jamAction(this.id, action);
    await this.refresh();
  };
}

export function useJamSession(id: string) {
  const session = useMemo(() => ({
    read: () => sessions.get(id)?.read() ?? empty,
    subscribe(notify: () => void) {
      const entry = sessions.get(id) ?? new JamSession(id, window.omgui, () => sessions.delete(id));
      sessions.set(id, entry);
      return entry.subscribe(notify);
    },
    async act(action: JamAction) { await sessions.get(id)?.act(action); },
    async refresh() { await sessions.get(id)?.refresh(); },
    async setDetail(detail: string | null) { await sessions.get(id)?.setDetail(detail); },
  }), [id]);
  const state = useSyncExternalStore(session.subscribe, session.read);
  return {state, act: session.act, refresh: session.refresh, setDetail: session.setDetail};
}
