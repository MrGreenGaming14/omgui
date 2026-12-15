import type {TranscriptActivity} from '../../../app/shared/api';

export const thoughtStreamKey = 'chat.thought_stream';
export type ThoughtStreamMode = 'omgui' | 'omp' | 'codex' | 'claude';

export function thoughtStreamMode(values: Record<string, string> | undefined): ThoughtStreamMode {
  const mode = values?.[thoughtStreamKey];
  return mode === 'omp' || mode === 'codex' || mode === 'claude' ? mode : 'omgui';
}

const thought: TranscriptActivity = {kind: 'thought', label: 'Thought', status: null, durationMs: null};
const tool: TranscriptActivity = {kind: 'tool', label: 'Tool call', status: null, durationMs: null};

export function visibleActivity(mode: ThoughtStreamMode, role: string, activity?: TranscriptActivity) {
  if (mode === 'omgui' || (role !== 'reasoning' && role !== 'tool')) return activity;
  if (mode === 'claude') {
    switch (activity?.status) {
      case 'awaiting-approval': case 'denied': case 'error': case 'cancelled': return activity;
      default: return null;
    }
  }
  return activity ?? (role === 'reasoning' ? thought : tool);
}
