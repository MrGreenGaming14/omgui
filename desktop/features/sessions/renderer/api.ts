import type {SessionRow} from '../../../app/shared/api';
import type {WorkspaceShortcutId} from '../../../ui/keymap';

export {sessionTitle} from './history';
export {useSessionChanges, useTranscriptChanges, sessionStateChanged} from './sessionChanges';

export type HistoryState =
  | { status: 'loading' }
  | { status: 'ready'; rows: SessionRow[] }
  | { status: 'error'; detail: string; rows?: SessionRow[] };

export interface SessionSections extends Omit<SessionGroups, 'projects'> {
  projects: {project: string; rows: SessionRow[]; active: boolean; open: boolean}[];
}

export interface SessionGroups {
  pinned: SessionRow[];
  projects: Map<string, SessionRow[]>;
  recent: SessionRow[];
}

export type NavigationCommand = Shortcut<
  'session.new' | 'session.next' | 'session.previous' | 'session.first' | 'project.next' | 'project.previous'
>;

type Shortcut<Id extends WorkspaceShortcutId> = Id;

export type SessionAction = {kind: 'rename' | 'move' | 'delete'; row: SessionRow};

export interface SessionActionDialogProps {
  action: SessionAction;
  onClose: () => void;
  onChanged: (kind: SessionAction['kind'], id: string) => void;
}
