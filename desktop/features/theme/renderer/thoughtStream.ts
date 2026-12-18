import type {TranscriptActivity} from '../../../app/shared/api';

export const thoughtStreamKey = 'chat.thought_stream';
export type ThoughtStreamMode = 'omgui' | 'omp' | 'codex' | 'claude';

export function thoughtStreamMode(values: Record<string, string> | undefined): ThoughtStreamMode {
  const mode = values?.[thoughtStreamKey];
  return mode === 'omp' || mode === 'codex' || mode === 'claude' ? mode : 'omgui';
}

const thought: TranscriptActivity = {kind: 'thought', label: 'Thought', status: null, durationMs: null};
const tool: TranscriptActivity = {kind: 'tool', label: 'Tool call', status: null, durationMs: null};

function visibleActivity(mode: ThoughtStreamMode, role: string, activity?: TranscriptActivity) {
  if (mode === 'omgui' || (role !== 'reasoning' && role !== 'tool')) return activity;
  if (mode === 'claude') {
    switch (activity?.status) {
      case 'awaiting-approval': case 'denied': case 'error': case 'cancelled': return activity;
      default: return null;
    }
  }
  return activity ?? (role === 'reasoning' ? thought : tool);
}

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

function policy(mode: ThoughtStreamMode): ThoughtStreamPolicy {
  return {
    key: mode,
    expandAll: mode === 'omp',
    expandLatest: mode === 'omgui',
    groupHistory: mode === 'omgui' || mode === 'codex',
    rotateWords: mode === 'claude',
    simpleWorking: mode !== 'claude',
    get anchorPolicy() { return mode === 'claude' ? thoughtStreams.codex : this; },
    show: (role, activity) => visibleActivity(mode, role, activity),
  };
}

export const thoughtStreams: Record<ThoughtStreamMode, ThoughtStreamPolicy> = {
  omgui: policy('omgui'), omp: policy('omp'), codex: policy('codex'), claude: policy('claude'),
};
