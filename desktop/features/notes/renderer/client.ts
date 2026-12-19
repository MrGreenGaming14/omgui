import {rendererClient} from '../../../ui/client';
import type {NotesApi} from '../shared/api';
import type {HostApi} from '../../../app/shared/api';

export const client = rendererClient<NotesApi & HostApi>;
