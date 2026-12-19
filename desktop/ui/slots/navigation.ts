import type {ComponentType} from 'react';
import type {DiffPanelProps} from '../../features/diff/renderer/api';
import type {NotesPanelProps} from '../../features/notes/renderer/api';
import type {ProjectActionDialogProps} from '../../features/projects/renderer/api';
import type {SessionActionDialogProps} from '../../features/sessions/renderer/api';
import type {UpdatesButtonProps} from '../../features/updates/renderer/api';
import type {UsageSummaryProps} from '../../features/usage/renderer/api';
import {createSlots} from '../slots';

interface NavigationSlots {
  DiffPanel: ComponentType<DiffPanelProps>;
  NotesPanel: ComponentType<NotesPanelProps>;
  ProjectActionDialog: ComponentType<ProjectActionDialogProps>;
  SessionActionDialog: ComponentType<SessionActionDialogProps>;
  UpdatesButton: ComponentType<UpdatesButtonProps>;
  UsageSummary: ComponentType<UsageSummaryProps>;
}

export const {useSlots, provide: provideNavigation} = createSlots<NavigationSlots>();
