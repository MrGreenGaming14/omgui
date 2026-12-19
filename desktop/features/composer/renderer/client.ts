import {rendererClient} from '../../../ui/client';
import type {SessionLaunchApi} from '../../sessions/shared/api';
import type {FilesApi} from '../../files/shared/api';

export const client = rendererClient<SessionLaunchApi & Pick<FilesApi, 'searchProjectFiles'>>;
