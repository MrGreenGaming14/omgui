import type {SessionSections} from './history';
import type {WorkspaceShortcutId} from '../../../ui/keymap';

type Shortcut<Id extends WorkspaceShortcutId> = Id;
export type NavigationCommand = Shortcut<
  'session.new' | 'session.next' | 'session.previous' | 'session.first' | 'project.next' | 'project.previous'
>;

function* visibleSessions({pinned, projects, recent}: SessionSections) {
  yield* pinned;
  for (const {open, rows} of projects) if (open) yield* rows;
  yield* recent;
}

export function sessionDestination(
  sections: SessionSections, selection: string | null, command: NavigationCommand, project?: string | null,
): string | null | undefined {
  switch (command) {
    case 'session.new': return null;
    case 'project.next':
    case 'project.previous':
      return stepProjectSession(sections, selection, command === 'project.next', project);
    case 'session.first':
    case 'session.next':
    case 'session.previous':
      break;
    default:
      command satisfies never;
      return undefined;
  }
  let first: string | undefined;
  let last: string | undefined;
  for (const {id} of visibleSessions(sections)) {
    first ??= id;
    if (command === 'session.first') break;
    if (command === 'session.next' && last === selection) return id;
    if (command === 'session.previous' && id === selection && last !== undefined) return last;
    last = id;
  }
  const target = command === 'session.previous' ? last : first;
  return target !== selection ? target : undefined;
}

export function stepProjectSession(
  {projects}: SessionSections,
  selection: string | null,
  forward: boolean,
  project?: string | null,
): string | undefined {
  const count = projects.length;
  if (!count) return undefined;
  const current = projects.findIndex(entry => project === undefined ? entry.active : entry.project === project);
  const step = forward ? 1 : -1;
  const start = current >= 0 ? current : forward ? -1 : 0;
  for (let offset = 1; offset <= count; offset++) {
    const index = ((start + offset * step) % count + count) % count;
    const first = projects[index].rows[0]?.id;
    if (first !== undefined) return first !== selection ? first : undefined;
  }
  return undefined;
}
