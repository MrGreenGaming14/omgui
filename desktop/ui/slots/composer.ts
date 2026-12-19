import type {ComponentType, ReactNode, RefObject} from 'react';
import type {VoiceSignal} from '../../features/composer/shared/api';
import type {ChatImageProps} from '../../features/images/renderer/api';
import type {SessionControlsProps} from '../../features/session-controls/shared/api';
import type {TranscriptRead} from '../../features/transcript/shared/api';
import {createSlots, type SharedSlots} from '../slots';

export interface ComposerProps {
  read: TranscriptRead; voice: ReactNode; voiceTrigger: ReactNode; voiceLabel?: string;
  outputRate: () => number | undefined; signal: VoiceSignal | null; rotateWords: boolean;
  editor: RefObject<HTMLTextAreaElement | null>;
}

export interface ComposerSlots extends Pick<SharedSlots, 'MessageContent'> {
  ChatImage: ComponentType<ChatImageProps>;
  MobileChanges: ComponentType<{session: string; project: string; branch?: string}>;
  SessionControls: ComponentType<SessionControlsProps>;
}

export const {SlotContext, useSlots, provide: provideComposer} = createSlots<ComposerSlots>();
