import type {Transcript} from '../../../app/shared/api';

export {useSelectedTranscript, useLiveTranscript, useDelegatedTranscript} from './useTranscript';
export {copyTranscriptMath} from './transcriptMathCopy';
export {activityHistory, activityPageStart, isLatestNotice, latestToolIndex, isNotice} from './transcriptModel';

export interface TranscriptRead {
  id: string | null;
  data?: Transcript;
  error?: string;
  startedAt?: number;
  revalidating?: true;
  streamingId?: string;
}
