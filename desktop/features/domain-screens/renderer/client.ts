import {rendererClient} from '../../../ui/client';
import type {DomainScreensApi} from '../shared/api';
import type {SessionControlsApi} from '../../session-controls/shared/api';
import type {HostApi} from '../../../app/shared/api';

export const client = rendererClient<DomainScreensApi & Pick<SessionControlsApi, 'sessionControls'> & HostApi>;
