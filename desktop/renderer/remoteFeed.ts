import {errorMessage} from './sessionActivityModel';

/** Share a read and its next deadline, not a cache of native state or ownership of a command. */
export function remoteFeed<T>(load: () => Promise<T>, interval: number) {
  const views = new Set<{accept: (value: T) => void; report: (error?: string) => void}>();
  let version = 0;
  let reading = false;
  let timer: number | undefined;

  function publish(value: T) {
    version++;
    for (const view of views) {
      view.report();
      view.accept(value);
    }
  }

  async function refresh() {
    if (!views.size) return;
    window.clearTimeout(timer);
    const request = ++version;
    reading = true;
    try {
      const value = await load();
      if (request !== version) return;
      publish(value);
    } catch (cause) {
      if (request !== version) return;
      for (const view of views) view.report(errorMessage(cause));
    }
    reading = false;
    timer = window.setTimeout(refresh, interval);
  }

  return {
    refresh,
    get version() { return version; },
    // A returned projection supersedes a pending poll. If another reply could
    // have overtaken this operation, ask native rather than order by arrival.
    commit(started: number, value: T) {
      if (started !== version) return refresh();
      window.clearTimeout(timer);
      reading = false;
      publish(value);
      if (views.size) timer = window.setTimeout(refresh, interval);
    },
    subscribe(accept: (value: T) => void, report: (error?: string) => void) {
      const view = {accept, report};
      views.add(view);
      if (!reading) void refresh();
      return () => {
        views.delete(view);
        if (!views.size) {
          version++;
          reading = false;
          window.clearTimeout(timer);
        }
      };
    },
  };
}
