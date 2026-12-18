import {accountsRequests, type AccountsApi} from '../../features/accounts/shared/wiring';
import {jamRequests, type JamApi} from '../../features/jam/shared/wiring';
import {peersRequests, type PeersApi} from '../../features/peers/shared/wiring';
import {remoteShellRequests, type RemoteShellApi} from '../../features/remote-shell/shared/wiring';
import {preferencesRequests, type PreferencesApi} from '../../features/preferences/shared/wiring';
import {profilesRequests, type ProfilesApi} from '../../features/profiles/shared/wiring';
import {processManagerRequests, type ProcessManagerApi} from '../../features/process-manager/shared/wiring';
import {userTilesRequests, type UserTilesApi} from '../../features/user-tiles/shared/wiring';
import {filesRequests, type FilesApi} from '../../features/files/shared/wiring';
import {diffRequests, type DiffApi} from '../../features/diff/shared/wiring';
import {terminalRequests, type TerminalApi} from '../../features/terminal/shared/wiring';
import {projectsRequests, type ProjectsApi} from '../../features/projects/shared/wiring';
import {sessionActivityRequests, type SessionActivityApi} from '../../features/session-activity/shared/wiring';
import {sessionControlsRequests, type SessionControlsApi} from '../../features/session-controls/shared/wiring';
import {sessionsRequests, type SessionsApi} from '../../features/sessions/shared/wiring';
import {surfacesRequests, type SurfacesApi} from '../../features/surfaces/shared/wiring';
import {updatesRequests, type UpdatesApi} from '../../features/updates/shared/wiring';
import {usageRequests, type UsageApi} from '../../features/usage/shared/wiring';
import {voiceRequests, type VoiceApi} from '../../features/voice/shared/wiring';
import {themeRequests, type ThemeApi} from '../../features/theme/shared/wiring';
import {domainScreensRequests, type DomainScreensApi} from '../../features/domain-screens/shared/wiring';
import {toolsRequests, type ToolsApi} from '../../features/tools/shared/wiring';
import type {Channels} from '../shared/features';

export type FeatureApi = AccountsApi & JamApi & PeersApi & PreferencesApi & ProfilesApi & ProcessManagerApi & ProjectsApi & FilesApi & DiffApi & TerminalApi & UserTilesApi & RemoteShellApi & SessionActivityApi & SessionControlsApi & SessionsApi & SurfacesApi & UpdatesApi & UsageApi & VoiceApi & ThemeApi & DomainScreensApi & ToolsApi;

export const features = {
  ...accountsRequests, ...preferencesRequests, ...profilesRequests, ...processManagerRequests, ...projectsRequests, ...sessionActivityRequests, ...sessionControlsRequests,
  ...sessionsRequests, ...surfacesRequests, ...updatesRequests, ...usageRequests, ...voiceRequests, ...filesRequests, ...diffRequests, ...terminalRequests, ...userTilesRequests, ...jamRequests,
  ...themeRequests, ...peersRequests, ...remoteShellRequests, ...domainScreensRequests, ...toolsRequests,
} satisfies Channels<FeatureApi>;
