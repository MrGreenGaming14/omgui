import type {TranscriptActivity} from '../../../app/shared/api';

import './theme.css';
export {attachTheme, useThoughtStream} from './liveTheme';

export interface ThoughtStreamPolicy {
  readonly key: string;
  readonly expandAll: boolean;
  readonly expandLatest: boolean;
  readonly groupHistory: boolean;
  readonly rotateWords: boolean;
  readonly simpleWorking: boolean;
  readonly anchorPolicy: ThoughtStreamPolicy;
  show(role: string, activity?: TranscriptActivity): TranscriptActivity | null | undefined;
}
