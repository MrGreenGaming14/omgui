import {rendererClient} from '../../../ui/client';
import type {ThemeApi} from '../shared/api';
import type {HostApi} from '../../../app/shared/api';

export const client = rendererClient<ThemeApi & HostApi>;
