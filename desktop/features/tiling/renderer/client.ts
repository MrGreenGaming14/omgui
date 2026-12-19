import {rendererClient} from '../../../ui/client';
import type {LayoutApi} from '../shared/api';
import type {HostApi} from '../../../app/shared/api';

export const client = rendererClient<LayoutApi & HostApi>;
