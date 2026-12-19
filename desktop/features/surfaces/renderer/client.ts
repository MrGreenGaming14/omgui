import {rendererClient} from '../../../ui/client';
import type {SurfacesApi} from '../shared/api';
import type {HostApi} from '../../../app/shared/api';

export const client = rendererClient<SurfacesApi & HostApi>;
