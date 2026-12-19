import {jamNoticeLabel} from '../shared/api';
import {jamRenderers} from './JamPanel';
import {JamProgramReviews} from './JamProgramReviews';
import manifest from '../shared/extension.json';

export const jamExtension = {
  id: manifest.id,
  tiles: jamRenderers,
  notices: {jam: jamNoticeLabel},
  slots: {'jam.reviews': JamProgramReviews},
};
