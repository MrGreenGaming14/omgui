import {useMemo, useSyncExternalStore} from 'react';
import type {JamAction, JamSnapshot} from '../shared/jam';

// Board and Graph may be visible together or in detached panes. Share one read
// per session and stop polling as soon as its last pane leaves the screen.
const sessions = new Map<string, JamSession>();
class JamSession {
  constructor(readonly id: string) {}
  private listeners = new Set<() => void>();
  private state: {snapshot?: JamSnapshot; error?: string} = {};
  private timer?: number;
  private pending?: Promise<void>;
  read = () => this.state;
  subscribe = (notify: () => void) => {
    this.listeners.add(notify);
    if (this.listeners.size === 1) {
      sessions.set(this.id, this);
      void this.refresh();
      this.timer = window.setInterval(() => void this.refresh(), 4000);
    }
    return () => {
      this.listeners.delete(notify);
      if (!this.listeners.size) {
        window.clearInterval(this.timer);
        sessions.delete(this.id);
      }
    };
  };
  refresh = () => this.pending ??= this.load().finally(() => { this.pending = undefined; });
  private async load() {
    try {
      const snapshot = await window.omgui.jamSnapshot(this.id, this.state.snapshot?.revision || null);
      if (snapshot === null && !this.state.error) return;
      this.state = {snapshot: snapshot ?? this.state.snapshot};
    } catch (error) {
      this.state = {...this.state, error: error instanceof Error ? error.message : String(error)};
    }
    for (const notify of this.listeners) notify();
  }
  act = async (action: JamAction) => {
    await window.omgui.jamAction(this.id, action);
    // A poll already in flight may have sampled the board before the write.
    await this.pending;
    if (this.listeners.size) await this.refresh();
  };
}

export function useJamSession(id: string) {
  const session = useMemo(() => {
    const entry = sessions.get(id) ?? new JamSession(id);
    sessions.set(id, entry);
    return entry;
  }, [id]);
  const state = useSyncExternalStore(session.subscribe, session.read);
  return {state, act: session.act, refresh: session.refresh};
}
