import {rendererClient} from '../../../ui/client';
import type {ProjectsApi, ProjectActionsApi} from '../shared/api';
import type {HostApi} from '../../../app/shared/api';

export const client = rendererClient<ProjectsApi & ProjectActionsApi & HostApi>;
