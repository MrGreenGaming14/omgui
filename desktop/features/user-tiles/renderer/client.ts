import {rendererClient} from '../../../ui/client';
import type {UserTilesApi} from '../shared/api';

import type {HostApi} from '../../../app/shared/api';

export const client = rendererClient<UserTilesApi & HostApi>;
