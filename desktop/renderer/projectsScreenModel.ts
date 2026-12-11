import type {
  PinnedProjectFile,
  ProjectOverview,
  ProjectSessionItem,
  ProjectSettingsEdit,
  ProjectSummary,
} from '../shared/projects';
import {formatRelativeTime} from './sessionsScreenModel';

export function sessionCountLabel(count: number): string {
  return count === 1 ? '1 session' : `${count} sessions`;
}

export function filterProjects(
  projects: readonly ProjectSummary[],
  query: string,
  pins: ReadonlySet<string> | null,
): ProjectSummary[] {
  const terms = query.toLocaleLowerCase().trim().split(/\s+/).filter(Boolean);
  const matching = terms.length === 0
    ? projects.slice()
    : projects.filter(project => {
      const haystack = `${project.name} ${project.cwd ?? ''}`.toLocaleLowerCase();
      return terms.every(term => haystack.includes(term));
    });
  if (!pins?.size) return matching;
  return matching.sort((a, b) => Number(pins.has(b.name)) - Number(pins.has(a.name)));
}

export function formatProjectSummaryMeta(project: ProjectSummary, nowMs: number): string {
  const parts = [
    project.cwd ?? 'No folder',
    sessionCountLabel(project.sessions),
  ];
  if (project.lastActive > 0) {
    parts.push(formatRelativeTime(project.lastActive, nowMs));
  }
  return parts.join(' · ');
}

export function digestStatusText(session: ProjectSessionItem): {text: string; tone: 'muted' | 'warn'} {
  if (session.excluded) return {text: 'not in context', tone: 'muted'};
  switch (session.digestState) {
    case 'fresh':
      return {
        text: session.digestModel ? `digest by ${session.digestModel}` : 'digest up to date',
        tone: 'muted',
      };
    case 'stale':
      return {text: 'digest out of date', tone: 'warn'};
    case 'missing':
      return {text: 'no digest yet', tone: 'muted'};
  }
}

export function formatProjectSessionMeta(session: ProjectSessionItem, nowMs: number): string {
  const turns = session.turns === 1 ? '1 turn' : `${session.turns} turns`;
  const parts = [
    ...(session.harness ? [session.harness] : []),
    turns,
    formatRelativeTime(session.lastActive, nowMs),
    digestStatusText(session).text,
  ];
  return parts.join(' · ');
}

export function deleteProjectDescription(sessionCount: number | null): string {
  if (!sessionCount) return 'Its instructions, notes and pins are removed.';
  if (sessionCount === 1) return 'Its instructions, notes and pins are removed. Its session is kept, in no project.';
  return `Its instructions, notes and pins are removed. Its ${sessionCount} sessions are kept, in no project.`;
}

export function draftFromOverview(overview: ProjectOverview): ProjectSettingsEdit {
  return {
    instructions: overview.instructions,
    pinned: overview.pinned.map(pin => pin.note ? {path: pin.path, note: pin.note} : {path: pin.path}),
    digestModel: overview.digestModel,
  };
}

function samePins(a: readonly PinnedProjectFile[], b: readonly PinnedProjectFile[]): boolean {
  return a.length === b.length && a.every((item, index) =>
    item.path === b[index].path && (item.note ?? '') === (b[index].note ?? ''));
}

export function isProjectSettingsDirty(overview: ProjectOverview, draft: ProjectSettingsEdit): boolean {
  const draftModel = draft.digestModel?.trim() || null;
  const savedModel = overview.digestModel?.trim() || null;
  return overview.instructions !== draft.instructions.trimEnd() ||
    !samePins(overview.pinned, draft.pinned) ||
    savedModel !== draftModel;
}

export function addPinnedFile(
  pinned: readonly PinnedProjectFile[],
  rawPath: string,
  rawNote: string,
): {pinned: PinnedProjectFile[]; added: boolean} {
  const path = rawPath.trim();
  const note = rawNote.trim();
  if (!path || pinned.some(item => item.path === path)) {
    return {pinned: pinned.slice(), added: false};
  }
  const entry: PinnedProjectFile = note ? {path, note} : {path};
  return {pinned: [...pinned, entry], added: true};
}

export function removePinnedFile(pinned: readonly PinnedProjectFile[], index: number): PinnedProjectFile[] {
  if (index < 0 || index >= pinned.length) return pinned.slice();
  return pinned.filter((_, i) => i !== index);
}

export function canCreateProject(
  name: string,
  folder: string,
  token: string | null,
  pending: boolean,
): boolean {
  return !pending && name.trim().length > 0 && folder.trim().length > 0 && token !== null;
}
