import type {TranscriptActivityPreview} from '../../../app/shared/api';

export {filePreviewLineCounts} from './toolPreviewModel';

export type ToolPreviewProps = (TranscriptActivityPreview | {kind: 'text'; output: string}) & {
  live: boolean; animateInitially: boolean;
};

export type ToolsPanelProps = {detached?: boolean};
