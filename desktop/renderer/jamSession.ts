import {useMemo, useSyncExternalStore} from 'react';
import type {JamAction, JamApi, JamReviews, JamSnapshot} from '../shared/jam';

type State<T> = {detail: string | null; snapshot?: T; error?: string};
const empty = {detail: null};
type Feed<T> = {
  jamSnapshot(id: string, revision: string | null, detail: string | null, waitMs: number): Promise<T | null>;
  jamAction: JamApi['jamAction'];
};

// Board and Graph may be visible together or in detached panes. Share one read
// per session and stop polling as soon as its last pane leaves the screen.
const sessions = new Map<string, JamSession<JamSnapshot>>();
const reviews = new Map<string, JamSession<JamReviews>>();
export class JamSession<T extends {revision: string} = JamSnapshot> {
  constructor(readonly id: string, private api: Feed<T>, private onIdle?: () => void) {}
  private listeners = new Set<() => void>();
  private state: State<T> = empty;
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
    let snapshot: T | null;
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
  private publish(state: State<T>) {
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

function useFeed<T extends {revision: string}>(id: string, feeds: Map<string, JamSession<T>>, api: Feed<T>) {
  const session = useMemo(() => ({
    read: (): State<T> => feeds.get(id)?.read() ?? empty,
    subscribe(notify: () => void) {
      const entry = feeds.get(id) ?? new JamSession(id, api, () => feeds.delete(id));
      feeds.set(id, entry);
      return entry.subscribe(notify);
    },
    async act(action: JamAction) { await feeds.get(id)?.act(action); },
    async refresh() { await feeds.get(id)?.refresh(); },
    async setDetail(detail: string | null) { await feeds.get(id)?.setDetail(detail); },
  }), [id, feeds, api]);
  const state = useSyncExternalStore(session.subscribe, session.read);
  return {state, act: session.act, refresh: session.refresh, setDetail: session.setDetail};
}

export function useJamSession(id: string) {
  return useFeed(id, sessions, window.omgui);
}

const reviewFeed: Feed<JamReviews> = {
  jamSnapshot: (id, revision, _detail, waitMs) => window.omgui.jamReviews(id, revision, waitMs),
  jamAction: (id, action) => window.omgui.jamAction(id, action),
};

export interface JamReviewFeed {
  state: State<JamReviews>;
  act(action: JamAction): Promise<void>;
  refresh(): Promise<void>;
}

export function useJamReviews(id: string): JamReviewFeed {
  return useFeed(id, reviews, reviewFeed);
}
