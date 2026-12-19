import type {ComponentType} from 'react';
import type {AccountsPanelProps} from '../../features/accounts/renderer/api';
import type {ModelRolesProps} from '../../features/preferences/shared/api';
import {createSlots} from '../slots';

interface DomainSlots {
  AccountsPanel: ComponentType<AccountsPanelProps>;
  ModelRoles: ComponentType<ModelRolesProps>;
}

export const {useSlots, provide: provideDomainScreens} = createSlots<DomainSlots>();
