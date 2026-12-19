import {rendererClient} from '../../../ui/client';
import type {SessionControlsApi, ModelCatalogApi} from '../shared/api';

export const client = rendererClient<SessionControlsApi & ModelCatalogApi>;
