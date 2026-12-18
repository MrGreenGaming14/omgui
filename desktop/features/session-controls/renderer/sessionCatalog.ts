import type {SessionControlState} from '../shared/sessionControls';
import {missingOmpDefault} from './draftModel';
import {modelErrorText} from './modelError';

interface SessionCatalogWatchOptions {
  projectScoped?: boolean;
}

type SessionCatalogWatch = (page: Pick<Document, 'hidden'>, listener: (watchError: string) => void) => () => void;

export type CatalogWatches = (session: string | null, project: string | null) => SessionCatalogWatch;

const invalidations = new Set<(stamp?: string) => void>();

export function invalidateModelCatalog(stamp?: string) {
  for (const refresh of invalidations) refresh(stamp);
}

export function createCatalogWatches(stamp: (project?: string) => Promise<string>): CatalogWatches {
  let shared: SessionCatalogWatch | undefined;
  return (session, project) => !session && project
    ? createSessionCatalogWatch(() => stamp(project), {projectScoped: true})
    : shared ??= createSessionCatalogWatch(stamp);
}

export function createSessionCatalogWatch(stamp: () => Promise<string>,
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
  function refresh(savedStamp?: string) {
    if (projectScoped) {
      pending = undefined;
      void refreshProject();
      return;
    }
    if (savedStamp !== undefined) {
      pending = undefined;
      revision = savedStamp;
      error = '';
    }
    publish();
  }
  return (page: Pick<Document, 'hidden'>, listener: (watchError: string) => void) => {
    if (!listeners.size) {
      invalidations.add(refresh);
      timer = setInterval(() => {
        for (const doc of listeners.values()) if (!doc.hidden) return void check();
      }, 1_500);
    }
    listeners.set(listener, page);
    if (revision === undefined && !error) void check();
    else listener(error);
    return () => {
      listeners.delete(listener);
      if (listeners.size) return;
      clearInterval(timer);
      invalidations.delete(refresh);
      pending = revision = undefined;
      error = '';
    };
  };
}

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
