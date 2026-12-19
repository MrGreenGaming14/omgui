import type {ComponentType} from 'react';
import type {DiffPanelProps} from '../../diff/renderer/api';
import type {NotesPanelProps} from '../../notes/renderer/api';
import type {ProjectActionDialogProps} from '../../projects/renderer/api';
import type {SessionActionDialogProps} from '../../sessions/renderer/api';
import type {UpdatesButtonProps} from '../../updates/renderer/api';
import type {UsageSummaryProps} from '../../usage/renderer/api';
import {createSlots} from '../../../ui/slots';

interface NavigationSlots {
  DiffPanel: ComponentType<DiffPanelProps>;
  NotesPanel: ComponentType<NotesPanelProps>;
  ProjectActionDialog: ComponentType<ProjectActionDialogProps>;
  SessionActionDialog: ComponentType<SessionActionDialogProps>;
  UpdatesButton: ComponentType<UpdatesButtonProps>;
  UsageSummary: ComponentType<UsageSummaryProps>;
}

export const {useSlots, provide: provideNavigation} = createSlots<NavigationSlots>();
