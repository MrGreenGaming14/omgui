import {accountsRequests, type AccountsApi} from './accounts';
import {jamRequests, type JamApi} from './jam';
import {preferencesRequests, type PreferencesApi} from './preferences';
import {processManagerRequests, type ProcessManagerApi} from './processManager';
import {projectToolsRequests, type ProjectToolsApi} from './projectTools';
import {sessionControlsRequests, type SessionControlsApi} from './sessionControls';
import {updatesRequests, type UpdatesApi} from './updates';
import {usageRequests, type UsageApi} from './usage';
import {voiceRequests, type VoiceApi} from './voice';
import {themeRequests, type ThemeApi} from './theme';
import type {Request} from './ipc';

export type FeatureApi = AccountsApi & JamApi & PreferencesApi & ProcessManagerApi & ProjectToolsApi & SessionControlsApi & UpdatesApi & UsageApi & VoiceApi & ThemeApi;

export const features = {
  ...accountsRequests, ...preferencesRequests, ...processManagerRequests, ...sessionControlsRequests, ...updatesRequests, ...usageRequests,
  ...voiceRequests, ...projectToolsRequests, ...jamRequests, ...themeRequests,
} satisfies {[K in keyof FeatureApi]: Request<Parameters<FeatureApi[K]>>};
