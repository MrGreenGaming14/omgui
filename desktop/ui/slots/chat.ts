import type {ComponentType, Context, ReactNode, RefObject} from 'react';
import type {Transcript} from '../../app/shared/api';
import type {ChatImageProps} from '../../features/images/renderer/api';
import type {SurfaceGalleryProps} from '../../features/surfaces/renderer/api';
import type {VoiceSignal} from '../../features/composer/shared/api';
import {createSlots, type MobileActions, type SharedSlots} from '../slots';
import type {ComposerProps} from './composer';

interface ChatSlots extends Pick<SharedSlots, 'MessageContent' | 'DecisionCards'> {
  ChatImage: ComponentType<ChatImageProps>;
  Composer: ComponentType<ComposerProps>;
  JamProgramReviews: ComponentType<{sessionId: string; empty?: ReactNode}>;
  LiveVoice: ComponentType<{
    session: string | null; controlsHost: HTMLElement; onLabel: (label?: string) => void; after: string | undefined;
    transcriptReady: boolean; onSignal: (voice: VoiceSignal | null) => void;
  }>;
  MobileHost: ComponentType<{project?: string}>;
  MobileNav: ComponentType<{
    id: string | null; title: string; actions: MobileActions; openProjects: () => void; children: ReactNode;
    find?: {open: () => void; input: RefObject<HTMLInputElement | null>; trigger: RefObject<HTMLButtonElement | null>};
  }>;
  NewSessionControls: ComponentType<{mobile?: boolean}>;
  PendingMessage: ComponentType<Transcript['messages'][number]>;
  PreviewScope: Context<string>;
  SurfaceGallery: ComponentType<SurfaceGalleryProps>;
  VoiceHistory: ComponentType<{children: ReactNode}>;
}

export const {useSlots, provide: provideChat} = createSlots<ChatSlots>();
