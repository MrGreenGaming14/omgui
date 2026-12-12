import {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {compareActivityIds, type ActivityRow, type TimelineUpdate} from '../shared/sessionTimeline';
import {errorMessage} from './sessionActivityModel';

/** Upsert only projected metadata; a patch never requires a transcript read. */
export function applyTimelineUpdate(previous: readonly ActivityRow[] | undefined, update: TimelineUpdate): readonly ActivityRow[] {
  const {removed, reset} = update;
  const compare = (a: ActivityRow, b: ActivityRow) => compareActivityIds(a.id, b.id);
  const rows = update.rows.every((row, index, all) => index === 0 || compare(all[index - 1], row) <= 0)
    ? update.rows : [...update.rows].sort(compare);
  if (reset || !previous) return rows;
  if (!rows.length && !removed.length) return previous;
  const drops = removed.length ? new Set(removed) : undefined;
  const merged: ActivityRow[] = [];
  let index = 0;
  for (const row of previous) {
    while (index < rows.length && compareActivityIds(rows[index].id, row.id) < 0) merged.push(rows[index++]);
    if (rows[index]?.id === row.id) merged.push(rows[index++]);
    else if (!drops || (!drops.has(row.id) && !row.ancestors.some(id => drops.has(id)))) merged.push(row);
  }
  while (index < rows.length) merged.push(rows[index++]);
  return merged;
}

interface TimelineView {
  rows?: readonly ActivityRow[];
  live?: boolean;
  harness?: string;
  error?: string;
}

const empty: TimelineView = {};
const updateDelayMs = 80;

export function useSessionTimeline(id: string | null, shown: boolean) {
  const source = useMemo(() => ({id, shown}), [id, shown]);
  const [state, setState] = useState<{source: typeof source; view: TimelineView}>();
  const request = useRef<() => void>(undefined);
  const refresh = useCallback(() => request.current?.(), []);

  useEffect(() => {
    if (!source.shown || !source.id) return;
    const sessionId = source.id;
    let active = true;
    let generation = 0;
    let revision: string | null = null;
    let rows: readonly ActivityRow[] | undefined;
    let live: boolean | undefined;
    let harness: string | undefined;
    let timer: number | undefined;
    let needsRead = false;
    let reading = false;
    function publish(view: TimelineView) { setState({source, view}); }

    async function read() {
      needsRead = false;
      reading = true;
      const readingGeneration = generation;
      try {
        const next = await window.omgui.sessionTimeline(sessionId, revision);
        if (!active || readingGeneration !== generation) return;
        const updated = applyTimelineUpdate(rows, next);
        if (rows !== updated || live !== next.live || harness !== next.harness) {
          publish({rows: updated, live: next.live, harness: next.harness});
        }
        revision = next.revision;
        rows = updated;
        live = next.live;
        harness = next.harness;
      } catch (error) {
        if (!active || readingGeneration !== generation) return;
        revision = null;
        rows = undefined;
        publish({error: errorMessage(error)});
      } finally {
        reading = false;
        if (active && needsRead) schedule();
      }
    }
    function schedule() {
      needsRead = true;
      if (reading || timer !== undefined) return;
      timer = window.setTimeout(() => {
        timer = undefined;
        void read();
      }, updateDelayMs);
    }
    function readNow() {
      window.clearTimeout(timer);
      timer = undefined;
      if (reading) needsRead = true;
      else void read();
    }
    request.current = readNow;
    const unsubscribe = window.omgui.watchSessionChanges(change => {
      if (!change) return; // A recovery resync arrives from the shared host feed.
      if (change.removed.includes(sessionId)) {
        generation++;
        revision = null;
        rows = undefined;
        needsRead = false;
        window.clearTimeout(timer);
        timer = undefined;
        publish({error: 'This session is no longer available.'});
      } else if (change.resync || (change.changed.includes(sessionId)
        && !change.deltas?.some(delta => delta.session === sessionId))) {
        // The feed suppresses text deltas if a session also had a structural change.
        schedule();
      }
    });
    readNow();
    return () => {
      active = false;
      request.current = undefined;
      unsubscribe();
      window.clearTimeout(timer);
    };
  }, [source]);

  return {...(state?.source === source ? state.view : empty), refresh};
}
