import type {ComponentType, Context, ReactNode, RefObject} from 'react';
import type {Transcript} from '../../transcript/shared/api';
import type {ChatImageProps} from '../../images/renderer/api';
import type {SurfaceGalleryProps} from '../../surfaces/renderer/api';
import type {VoiceSignal} from '../../composer/shared/api';
import {createSlots, type SharedSlots} from '../../../ui/slots';
import type {ComposerProps} from '../../composer/renderer/api';
import type {ExtensionSlotProps} from '../../extensions/renderer/api';

import type {MobileActions} from '../../navigation/renderer/api';
import type {DecisionCardsProps} from '../../decisions/renderer/api';
import type {TranscriptRead} from '../../transcript/shared/api';
import type {VoiceBlock} from '../../voice/renderer/api';
import type {DelegatedChild} from '../../session-activity/renderer/api';
import type {SurfaceReferenceItem} from '../../surfaces/renderer/api';
import type {ThoughtStreamPolicy} from '../../theme/renderer/api';

type Messages = Transcript['messages'];
type Galleries = ReadonlyMap<string, readonly SurfaceReferenceItem[]>;

interface ChatSlots extends Pick<SharedSlots, 'MessageContent'> {
  DecisionCards: ComponentType<DecisionCardsProps>;
  useLiveTranscript(): TranscriptRead;
  useSelectedTranscript(id: string | null): {read: TranscriptRead; retry(): void; outputRate(): number | undefined};
  useDelegatedTranscript(id: string): {read: TranscriptRead; retry(): void};
  useConversationStatus(read: TranscriptRead): {needsInput: boolean; status?: string};
  useOutgoing(messages?: Messages): Messages | undefined;
  useDelegatedChildren(options: {session: string | null; visible: boolean}): {children?: DelegatedChild[]; stop(id: number): Promise<void>};
  useVoiceHistory(session: string | null): readonly VoiceBlock[];
  useThoughtStream(): ThoughtStreamPolicy;
  turnSurfaceReferences(messages: Messages, options: {working: boolean; cwd?: string; previous?: Galleries}): Galleries;
  voiceAnchors(messages: Messages | undefined, history: readonly VoiceBlock[]): Map<number, VoiceBlock[]>;
  imageTokens(text: string): Iterable<{number: number; digits: string; token: string; start: number}>;
  imageColor(number: number): number;
  copyTranscriptMath(event: ClipboardEvent, document: Document): void;
  stepChatTextSize(direction: 1 | -1): Promise<void>;
  ChatImage: ComponentType<ChatImageProps>;
  Composer: ComponentType<ComposerProps>;
  ExtensionSlot: ComponentType<ExtensionSlotProps>;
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
