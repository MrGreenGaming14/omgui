import {createContext, createElement, useContext, type ComponentType, type Context, type ReactNode, type RefObject} from 'react';
import type {FullOutputRef, PendingDecision, Transcript, TranscriptActivity} from '../app/shared/api';
import type {AccountsPanelProps} from '../features/accounts/renderer/api';
import type {AgentDefinitionsScreenProps} from '../features/domain-screens/renderer/api';
import type {ChatImageProps, ImageInspectorProps} from '../features/images/renderer/api';
import type {MermaidPreviewProps} from '../features/mermaid/renderer/api';
import type {SurfaceGalleryProps, SurfaceReferenceProps} from '../features/surfaces/renderer/api';
import type {ToolPreviewProps, ToolsPanelProps} from '../features/tools/renderer/api';
import type {ProjectActionDialogProps} from '../features/projects/renderer/api';
import type {NotesPanelProps} from '../features/notes/renderer/api';
import type {DiffPanelProps} from '../features/diff/renderer/api';
import type {TerminalViewProps} from '../features/terminal/renderer/api';
import type {ProjectFileLinkProps} from '../features/files/renderer/api';
import type {UpdatesButtonProps} from '../features/updates/renderer/api';
import type {ModelRolesProps} from '../features/preferences/shared/api';
import type {TranscriptRead} from '../features/transcript/shared/api';
import type {VoiceSignal} from '../features/composer/shared/api';
import type {SessionControlsProps} from '../features/session-controls/shared/api';
import type {SessionActionDialogProps} from '../features/sessions/renderer/api';
import type {UsageSummaryProps} from '../features/usage/renderer/api';

export type SidebarPage = 'Usage' | 'Updates' | 'Configs' | 'Settings' | 'Accounts';

export interface MobileActions {
  openPage: (page: SidebarPage) => void;
  manageTiles: () => void;
  openCommands: () => void;
  openRules: () => void;
}

export interface RendererSlots {
  AccountsPanel: ComponentType<AccountsPanelProps>;
  AgentDefinitionsScreen: ComponentType<AgentDefinitionsScreenProps>;
  ChatImage: ComponentType<ChatImageProps>;
  DiffPanel: ComponentType<DiffPanelProps>;
  ImageInspector: ComponentType<ImageInspectorProps>;
  MermaidPreview: ComponentType<MermaidPreviewProps>;
  ModelRoles: ComponentType<ModelRolesProps>;
  NotesPanel: ComponentType<NotesPanelProps>;
  ProjectActionDialog: ComponentType<ProjectActionDialogProps>;
  ProjectFileLink: ComponentType<ProjectFileLinkProps>;
  SessionActionDialog: ComponentType<SessionActionDialogProps>;
  SessionControls: ComponentType<SessionControlsProps>;
  SurfaceGallery: ComponentType<SurfaceGalleryProps>;
  SurfaceReference: ComponentType<SurfaceReferenceProps>;
  TerminalView: ComponentType<TerminalViewProps>;
  ToolPreview: ComponentType<ToolPreviewProps>;
  ToolsPanel: ComponentType<ToolsPanelProps>;
  UpdatesButton: ComponentType<UpdatesButtonProps>;
  UsageSummary: ComponentType<UsageSummaryProps>;
  Composer: ComponentType<{
    read: TranscriptRead; voice: ReactNode; voiceTrigger: ReactNode; voiceLabel?: string;
    outputRate: () => number | undefined; signal: VoiceSignal | null; rotateWords: boolean;
    editor: RefObject<HTMLTextAreaElement | null>;
  }>;
  DecisionCards: ComponentType<{
    decisions: readonly PendingDecision[]; onAnswer: (id: string, values: string[], reason: string) => Promise<void>;
  }>;
  Elapsed: ComponentType<{startedAt: number}>;
  FullOutputAction: ComponentType<{sessionId?: string; output?: FullOutputRef}>;
  JamProgramReviews: ComponentType<{sessionId: string; empty?: ReactNode}>;
  LiveVoice: ComponentType<{
    session: string | null; controlsHost: HTMLElement; onLabel: (label?: string) => void; after: string | undefined;
    transcriptReady: boolean; onSignal: (voice: VoiceSignal | null) => void;
  }>;
  MessageContent: ComponentType<{
    role: string; text: string; sessionId?: string; activity?: TranscriptActivity;
    autoExpandPreview?: boolean; fullActivity?: boolean; working?: boolean; streaming?: boolean;
  }>;
  MobileChanges: ComponentType<{session: string; project: string; branch?: string}>;
  MobileHost: ComponentType<{project?: string}>;
  MobileNav: ComponentType<{
    id: string | null; title: string; actions: MobileActions; openProjects: () => void; children: ReactNode;
    find?: {open: () => void; input: RefObject<HTMLInputElement | null>; trigger: RefObject<HTMLButtonElement | null>};
  }>;
  NewSessionControls: ComponentType<{mobile?: boolean}>;
  PendingMessage: ComponentType<Transcript['messages'][number]>;
  PreviewScope: Context<string>;
  SheetTitle: ComponentType<{title: string; close: () => void}>;
  ThemeAppearance: ComponentType;
  VoiceHistory: ComponentType<{children: ReactNode}>;
  WebAppPanel: ComponentType;
}

export const SlotContext = createContext<RendererSlots | null>(null);

export function useSlots() {
  const slots = useContext(SlotContext);
  if (!slots) throw new Error('useSlots requires a WorkspaceSlots provider');
  return slots;
}

export function registerSlots(slots: RendererSlots) {
  return function WorkspaceSlots({children}: {children: ReactNode}) {
    return createElement(SlotContext, {value: slots}, children);
  };
}
