import type {ReactNode, RefObject} from 'react';
import type {VoiceSignal} from '../shared/api';
import type {TranscriptRead} from '../../transcript/shared/api';

export interface ComposerProps {
  read: TranscriptRead; voice: ReactNode; voiceTrigger: ReactNode; voiceLabel?: string;
  outputRate: () => number | undefined; signal: VoiceSignal | null; rotateWords: boolean;
  editor: RefObject<HTMLTextAreaElement | null>;
}

export type SessionActionResult = true | string;
