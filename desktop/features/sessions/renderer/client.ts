import {rendererClient} from '../../../ui/client';
import type {SessionsApi, SessionActionsApi} from '../shared/api';
import type {NotesApi} from '../../notes/shared/api';

export const client = rendererClient<SessionsApi & SessionActionsApi & Pick<NotesApi, 'listNoteProjects'>>;
