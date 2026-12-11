import {accountsRequests, type AccountsApi} from './accounts';
import {jamRequests, type JamApi} from './jam';
import {preferencesRequests, type PreferencesApi} from './preferences';
import {processManagerRequests, type ProcessManagerApi} from './processManager';
import {projectsRequests, type ProjectsApi} from './projects';
import {projectToolsRequests, type ProjectToolsApi} from './projectTools';
import {sessionActivityRequests, type SessionActivityApi} from './sessionActivity';
import {sessionControlsRequests, type SessionControlsApi} from './sessionControls';
import {sessionsRequests, type SessionsApi} from './sessions';
import {updatesRequests, type UpdatesApi} from './updates';
import {usageRequests, type UsageApi} from './usage';
import {voiceRequests, type VoiceApi} from './voice';
import {themeRequests, type ThemeApi} from './theme';
import {domainScreensRequests, type DomainScreensApi} from './domainScreens';
import type {Request} from './ipc';

export type FeatureApi = AccountsApi & JamApi & PreferencesApi & ProcessManagerApi & ProjectsApi & ProjectToolsApi & SessionActivityApi & SessionControlsApi & SessionsApi & UpdatesApi & UsageApi & VoiceApi & ThemeApi & DomainScreensApi;

export const features = {
  ...accountsRequests, ...preferencesRequests, ...processManagerRequests, ...projectsRequests, ...sessionActivityRequests, ...sessionControlsRequests,
  ...sessionsRequests, ...updatesRequests, ...usageRequests, ...voiceRequests, ...projectToolsRequests, ...jamRequests, ...themeRequests,
  ...domainScreensRequests,
} satisfies {[K in keyof FeatureApi]: Request<Parameters<FeatureApi[K]>>};
