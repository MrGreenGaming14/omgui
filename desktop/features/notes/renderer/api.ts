import type {RefObject} from 'react';

export type NotesPanelProps = {project: string | null} & (
  | {onClose: () => void; closeRequest?: never}
  | {onClose?: never; closeRequest: RefObject<((id: number) => void) | null>}
);
