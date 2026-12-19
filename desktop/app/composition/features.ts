import {accountsRequests} from '../../features/accounts/shared/wiring';
import type {AccountsApi} from '../../features/accounts/shared/api';
import {jamRequests} from '../../features/jam/shared/wiring';
import type {JamApi} from '../../features/jam/shared/api';
import {peersRequests} from '../../features/peers/shared/wiring';
import type {PeersApi} from '../../features/peers/shared/api';
import {remoteShellRequests} from '../../features/remote-shell/shared/wiring';
import type {RemoteShellApi} from '../../features/remote-shell/shared/api';
import {preferencesRequests} from '../../features/preferences/shared/wiring';
import type {PreferencesApi} from '../../features/preferences/shared/api';
import {profilesRequests} from '../../features/profiles/shared/wiring';
import type {ProfilesApi} from '../../features/profiles/shared/api';
import {processManagerRequests} from '../../features/process-manager/shared/wiring';
import type {ProcessManagerApi} from '../../features/process-manager/shared/api';
import {userTilesRequests} from '../../features/user-tiles/shared/wiring';
import type {UserTilesApi} from '../../features/user-tiles/shared/api';
import {filesRequests} from '../../features/files/shared/wiring';
import type {FilesApi} from '../../features/files/shared/api';
import {diffRequests} from '../../features/diff/shared/wiring';
import type {DiffApi} from '../../features/diff/shared/api';
import {terminalRequests} from '../../features/terminal/shared/wiring';
import type {TerminalApi} from '../../features/terminal/shared/api';
import {projectsRequests} from '../../features/projects/shared/wiring';
import type {ProjectsApi} from '../../features/projects/shared/api';
import {sessionActivityRequests} from '../../features/session-activity/shared/wiring';
import type {SessionActivityApi} from '../../features/session-activity/shared/api';
import {sessionControlsRequests} from '../../features/session-controls/shared/wiring';
import type {SessionControlsApi} from '../../features/session-controls/shared/api';
import {sessionsRequests} from '../../features/sessions/shared/wiring';
import type {SessionsApi} from '../../features/sessions/shared/api';
import {surfacesRequests} from '../../features/surfaces/shared/wiring';
import type {SurfacesApi} from '../../features/surfaces/shared/api';
import {updatesRequests} from '../../features/updates/shared/wiring';
import type {UpdatesApi} from '../../features/updates/shared/api';
import {usageRequests} from '../../features/usage/shared/wiring';
import type {UsageApi} from '../../features/usage/shared/api';
import {voiceRequests} from '../../features/voice/shared/wiring';
import type {VoiceApi} from '../../features/voice/shared/api';
import {themeRequests} from '../../features/theme/shared/wiring';
import type {ThemeApi} from '../../features/theme/shared/api';
import {domainScreensRequests} from '../../features/domain-screens/shared/wiring';
import type {DomainScreensApi} from '../../features/domain-screens/shared/api';
import {toolsRequests} from '../../features/tools/shared/wiring';
import type {ToolsApi} from '../../features/tools/shared/api';
import type {Channels} from '../shared/features';

export type FeatureApi = AccountsApi & JamApi & PeersApi & PreferencesApi & ProfilesApi & ProcessManagerApi & ProjectsApi & FilesApi & DiffApi & TerminalApi & UserTilesApi & RemoteShellApi & SessionActivityApi & SessionControlsApi & SessionsApi & SurfacesApi & UpdatesApi & UsageApi & VoiceApi & ThemeApi & DomainScreensApi & ToolsApi;

export const features = {
  ...accountsRequests, ...preferencesRequests, ...profilesRequests, ...processManagerRequests, ...projectsRequests, ...sessionActivityRequests, ...sessionControlsRequests,
  ...sessionsRequests, ...surfacesRequests, ...updatesRequests, ...usageRequests, ...voiceRequests, ...filesRequests, ...diffRequests, ...terminalRequests, ...userTilesRequests, ...jamRequests,
  ...themeRequests, ...peersRequests, ...remoteShellRequests, ...domainScreensRequests, ...toolsRequests,
} satisfies Channels<FeatureApi>;
