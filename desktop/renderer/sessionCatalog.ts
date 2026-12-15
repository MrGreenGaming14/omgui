import type {SessionControlState} from '../shared/sessionControls';
import {missingOmpDefault} from './draftModel';
import {modelErrorText} from './modelError';

// Chat tiles share a single cheap stamp read. A detached chat can be visible
// even when the opener (which owns the renderer and the IPC bridge) is hidden.
export interface SessionCatalogWatchOptions {
  // Project-scoped watches track their own stamp and must ignore the global
  // saved revision carried by omgui:modelsRefresh.
  projectScoped?: boolean;
}

export type SessionCatalogWatch = (page: Pick<Document, 'hidden'>, listener: (watchError: string) => void) => () => void;

export function createSessionCatalogWatch(events: EventTarget, stamp: () => Promise<string>,
  {projectScoped = false}: SessionCatalogWatchOptions = {}): SessionCatalogWatch {
  const listeners = new Map<(watchError: string) => void, Pick<Document, 'hidden'>>();
  let timer: ReturnType<typeof setInterval> | undefined;
  let pending: Promise<string> | undefined;
  let revision: string | undefined;
  let error = '';

  function publish() {
    for (const listener of listeners.keys()) listener(error);
  }
  async function check() {
    if (pending) return;
    const request = pending = stamp();
    try {
      const next = await request;
      if (pending !== request || next === revision && !error) return;
      revision = next;
      error = '';
      publish();
    } catch (cause) {
      if (pending !== request || error) return;
      error = `Cannot watch model settings. ${modelErrorText(cause)}`;
      publish();
    } finally {
      if (pending === request) pending = undefined;
    }
  }
  async function refreshProject() {
    let request: Promise<string> | undefined;
    try {
      request = pending = stamp();
      const next = await request;
      if (pending !== request) return;
      pending = undefined;
      revision = next;
      error = '';
      publish();
    } catch (cause) {
      if (request !== undefined && pending !== request) return;
      pending = undefined;
      error = `Cannot watch model settings. ${modelErrorText(cause)}`;
      publish();
    }
  }
  function refresh(event: Event) {
    if (projectScoped) {
      // A global save detail is not this project's revision. Establish the
      // project's new baseline before triggering the catalog read, so edits
      // during that read are still observed by the next poll.
      pending = undefined;
      void refreshProject();
      return;
    }
    if ('detail' in event && typeof event.detail === 'string') {
      // A save supersedes any stamp read that started before it completed.
      pending = undefined;
      revision = event.detail;
      error = '';
    }
    publish();
  }
  return (page: Pick<Document, 'hidden'>, listener: (watchError: string) => void) => {
    if (!listeners.size) {
      events.addEventListener('omgui:modelsRefresh', refresh);
      timer = setInterval(() => {
        for (const doc of listeners.values()) if (!doc.hidden) return void check();
      }, 1_500);
    }
    listeners.set(listener, page);
    // Establish a baseline *before* loading the first catalog, so edits during
    // that load are observed on the following poll, not mistaken for baseline.
    if (revision === undefined && !error) void check();
    else listener(error);
    return () => {
      listeners.delete(listener);
      if (listeners.size) return;
      clearInterval(timer);
      events.removeEventListener('omgui:modelsRefresh', refresh);
      pending = revision = undefined;
      error = '';
    };
  };
}

// Lightweight updates omit the catalog. Full reads can also succeed for the
// live session but fail for one of the two independent configuration sources.
export function mergeSessionCatalog(previous: SessionControlState | undefined, next: SessionControlState,
  catalog: boolean, draft: boolean): SessionControlState {
  if (!previous) return next;
  const omp = next.harness === 'omp';
  const keepModels = !catalog || (omp && next.modelUnavailable && !previous.modelUnavailable &&
    !missingOmpDefault(next.harness, next.modelUnavailable));
  const keepRoles = !catalog || (omp && next.rolesUnavailable && !previous.rolesUnavailable);
  if (!keepModels && !keepRoles) return next;
  return {
    ...next,
    ...(keepModels && {models: previous.models, modelUnavailable: previous.modelUnavailable}),
    ...(keepRoles && {roles: previous.roles, roleModels: previous.roleModels, rolesUnavailable: previous.rolesUnavailable}),
    ...(draft && {model: previous.model, effort: previous.effort}),
  };
}
