import {rendererClient} from '../../../ui/client';
import type {ProfilesApi} from '../shared/api';

export const client = rendererClient<ProfilesApi>;
