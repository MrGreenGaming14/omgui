import {rendererClient} from '../../../ui/client';
import type {DomainScreensApi} from '../shared/api';
import type {SessionControlsApi} from '../../session-controls/shared/api';
import type {HostApi} from '../../../app/shared/api';

import type {PreferencesApi} from '../../preferences/shared/api';

export const client = rendererClient<Pick<PreferencesApi, 'preferencesChooseProject'> & DomainScreensApi & Pick<SessionControlsApi, 'sessionControls'> & HostApi>;
