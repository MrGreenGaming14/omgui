import type {ActivityPreview} from '../../../app/shared/api';

export type ToolPreviewProps = (ActivityPreview | {kind: 'text'; output: string}) & {
  live: boolean; animateInitially: boolean;
};

export type ToolsPanelProps = {detached?: boolean};
