import {rendererClient} from '../../../ui/client';
import type {FilesApi} from '../shared/api';

export const client = rendererClient<FilesApi>;
