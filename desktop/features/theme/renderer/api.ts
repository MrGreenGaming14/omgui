import type {MessageActivity} from '../../../app/shared/api';

export interface ThoughtStreamPolicy {
  readonly key: string;
  readonly expandAll: boolean;
  readonly expandLatest: boolean;
  readonly groupHistory: boolean;
  readonly rotateWords: boolean;
  readonly simpleWorking: boolean;
  readonly anchorPolicy: ThoughtStreamPolicy;
  show(role: string, activity?: MessageActivity): MessageActivity | null | undefined;
}
