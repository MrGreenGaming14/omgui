import {rendererClient} from '../../../ui/client';
import type {ImagesApi} from '../shared/api';

export const client = rendererClient<Pick<ImagesApi, 'sentImage'>>;
