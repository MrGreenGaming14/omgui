import {accountsRequests, type AccountsApi} from '../../features/accounts/shared/accounts';
import {jamRequests, type JamApi} from '../../features/jam/shared/jam';
import {peersRequests, type PeersApi} from '../../features/peers/shared/peers';
import {remoteShellRequests, type RemoteShellApi} from '../../features/remote-shell/shared/remoteShell';
import {preferencesRequests, type PreferencesApi} from '../../features/preferences/shared/preferences';
import {profilesRequests, type ProfilesApi} from '../../features/profiles/shared/profiles';
import {processManagerRequests, type ProcessManagerApi} from '../../features/process-manager/shared/processManager';
import {projectsRequests, type ProjectsApi} from '../../features/projects/shared/projects';
import {projectToolsRequests, type ProjectToolsApi} from '../../features/projects/shared/projectTools';
import {sessionActivityRequests, type SessionActivityApi} from '../../features/session-activity/shared/sessionActivity';
import {sessionControlsRequests, type SessionControlsApi} from '../../features/session-controls/shared/sessionControls';
import {sessionsRequests, type SessionsApi} from '../../features/sessions/shared/sessions';
import {surfacesRequests, type SurfacesApi} from '../../features/surfaces/shared/surfaces';
import {updatesRequests, type UpdatesApi} from '../../features/updates/shared/updates';
import {usageRequests, type UsageApi} from '../../features/usage/shared/usage';
import {voiceRequests, type VoiceApi} from '../../features/voice/shared/voice';
import {themeRequests, type ThemeApi} from '../../features/theme/shared/theme';
import {domainScreensRequests, type DomainScreensApi} from '../../features/domain-screens/shared/domainScreens';
import {toolsRequests, type ToolsApi} from '../../features/tools/shared/tools';
import type {Request} from './request';

export type FeatureApi = AccountsApi & JamApi & PeersApi & PreferencesApi & ProfilesApi & ProcessManagerApi & ProjectsApi & ProjectToolsApi & RemoteShellApi & SessionActivityApi & SessionControlsApi & SessionsApi & SurfacesApi & UpdatesApi & UsageApi & VoiceApi & ThemeApi & DomainScreensApi & ToolsApi;

export const features = {
  ...accountsRequests, ...preferencesRequests, ...profilesRequests, ...processManagerRequests, ...projectsRequests, ...sessionActivityRequests, ...sessionControlsRequests,
  ...sessionsRequests, ...surfacesRequests, ...updatesRequests, ...usageRequests, ...voiceRequests, ...projectToolsRequests, ...jamRequests,
  ...themeRequests, ...peersRequests, ...remoteShellRequests, ...domainScreensRequests, ...toolsRequests,
} satisfies {[K in keyof FeatureApi]: Request<Parameters<FeatureApi[K]>, K>};
