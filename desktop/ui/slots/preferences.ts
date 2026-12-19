import type {ComponentType} from 'react';
import type {AccountsPanelProps} from '../../features/accounts/renderer/api';
import type {AgentDefinitionsScreenProps} from '../../features/domain-screens/renderer/api';
import type {ToolsPanelProps} from '../../features/tools/renderer/api';
import {createSlots} from '../slots';

interface PreferencesSlots {
  AccountsPanel: ComponentType<AccountsPanelProps>;
  AgentDefinitionsScreen: ComponentType<AgentDefinitionsScreenProps>;
  ThemeAppearance: ComponentType;
  ToolsPanel: ComponentType<ToolsPanelProps>;
  WebAppPanel: ComponentType;
}

export const {useSlots, provide: providePreferences} = createSlots<PreferencesSlots>();
