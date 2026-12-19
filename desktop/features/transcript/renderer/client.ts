import {rendererClient} from '../../../ui/client';
import type {TranscriptApi} from '../shared/api';
import type {ImagesApi} from '../../images/shared/api';

export const client = rendererClient<TranscriptApi & Pick<ImagesApi, 'probeSessionImage' | 'readSessionImage'>>;
