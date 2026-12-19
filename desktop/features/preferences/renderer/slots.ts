import type {ComponentType} from 'react';
import type {AccountsPanelProps} from '../../accounts/renderer/api';
import type {AgentDefinitionsScreenProps} from './api';
import type {ToolsPanelProps} from '../../tools/renderer/api';
import {createSlots} from '../../../ui/slots';

interface PreferencesSlots {
  AccountsPanel: ComponentType<AccountsPanelProps>;
  AgentDefinitionsScreen: ComponentType<AgentDefinitionsScreenProps>;
  ExtensionSettings: ComponentType;
  ThemeAppearance: ComponentType;
  ToolsPanel: ComponentType<ToolsPanelProps>;
  WebAppPanel: ComponentType;
}

export const {useSlots, provide: providePreferences} = createSlots<PreferencesSlots>();
