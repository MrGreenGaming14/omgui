import {rendererClient} from '../../../ui/client';
import type {AccountsApi} from '../shared/api';
import type {HostApi} from '../../../app/shared/api';

export const client = rendererClient<AccountsApi & HostApi>;
