import type {HostApi, WorkspaceApi} from '../shared/api';
import type {ProjectActionsApi} from '../../features/projects/shared/api';
import type {SessionActionsApi, SessionLaunchApi} from '../../features/sessions/shared/api';
import type {ComposerApi} from '../../features/composer/shared/api';
import type {FullOutputApi} from '../../features/full-output/shared/api';
import type {TranscriptApi} from '../../features/transcript/shared/api';
import type {MermaidApi} from '../../features/mermaid/shared/api';
import type {ImagesApi} from '../../features/images/shared/api';
import type {LayoutApi} from '../../features/tiling/shared/api';
import type {NotesApi} from '../../features/notes/shared/api';
import type {WindowSettingsApi} from '../../features/preferences/shared/api';
import type {WebApi} from '../../features/web/shared/api';
import type {FeatureApi} from './features';

export interface OmguiApi extends FeatureApi, HostApi, WorkspaceApi, ProjectActionsApi, SessionActionsApi, SessionLaunchApi,
  ComposerApi, FullOutputApi, TranscriptApi, MermaidApi, ImagesApi, LayoutApi, NotesApi, WindowSettingsApi, WebApi {}

export type RequestBridge = Pick<OmguiApi, keyof AsyncApi | 'authorizeTileWindow'>;

export type AsyncApi = Omit<OmguiApi, 'host' | 'onHarnessesChanged' | 'webAccess' | 'fastRefresh' | 'watchSessionChanges' | 'onNotesCloseRequested' | 'authorizeTileWindow'>;
