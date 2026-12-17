import {accountsRequests, type AccountsApi} from '../../features/accounts/shared/api';
import {jamRequests, type JamApi} from '../../features/jam/shared/api';
import {peersRequests, type PeersApi} from '../../features/peers/shared/api';
import {remoteShellRequests, type RemoteShellApi} from '../../features/remote-shell/shared/api';
import {preferencesRequests, type PreferencesApi} from '../../features/preferences/shared/api';
import {profilesRequests, type ProfilesApi} from '../../features/profiles/shared/api';
import {processManagerRequests, type ProcessManagerApi} from '../../features/process-manager/shared/api';
import {projectsRequests, type ProjectsApi, projectToolsRequests, type ProjectToolsApi} from '../../features/projects/shared/api';
import {sessionActivityRequests, type SessionActivityApi} from '../../features/session-activity/shared/api';
import {sessionControlsRequests, type SessionControlsApi} from '../../features/session-controls/shared/api';
import {sessionsRequests, type SessionsApi} from '../../features/sessions/shared/api';
import {surfacesRequests, type SurfacesApi} from '../../features/surfaces/shared/api';
import {updatesRequests, type UpdatesApi} from '../../features/updates/shared/api';
import {usageRequests, type UsageApi} from '../../features/usage/shared/api';
import {voiceRequests, type VoiceApi} from '../../features/voice/shared/api';
import {themeRequests, type ThemeApi} from '../../features/theme/shared/api';
import {domainScreensRequests, type DomainScreensApi} from '../../features/domain-screens/shared/api';
import {toolsRequests, type ToolsApi} from '../../features/tools/shared/api';
import type {Channels} from '../shared/features';

export type FeatureApi = AccountsApi & JamApi & PeersApi & PreferencesApi & ProfilesApi & ProcessManagerApi & ProjectsApi & ProjectToolsApi & RemoteShellApi & SessionActivityApi & SessionControlsApi & SessionsApi & SurfacesApi & UpdatesApi & UsageApi & VoiceApi & ThemeApi & DomainScreensApi & ToolsApi;

export const features = {
  ...accountsRequests, ...preferencesRequests, ...profilesRequests, ...processManagerRequests, ...projectsRequests, ...sessionActivityRequests, ...sessionControlsRequests,
  ...sessionsRequests, ...surfacesRequests, ...updatesRequests, ...usageRequests, ...voiceRequests, ...projectToolsRequests, ...jamRequests,
  ...themeRequests, ...peersRequests, ...remoteShellRequests, ...domainScreensRequests, ...toolsRequests,
} satisfies Channels<FeatureApi>;
