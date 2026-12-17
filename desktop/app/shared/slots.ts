import {createContext, useContext, type ComponentType, type Context, type ReactNode, type RefObject} from 'react';
import type {FullOutputRef, PendingDecision, Transcript, TranscriptActivity} from './api';

export type SidebarPage = 'Usage' | 'Updates' | 'Configs' | 'Settings' | 'Accounts';

export interface MobileActions {
  openPage: (page: SidebarPage) => void;
  manageTiles: () => void;
  openCommands: () => void;
  openRules: () => void;
}

export interface SlotTypes {}

export interface RendererSlots {
  AccountsPanel: ComponentType<SlotTypes['AccountsPanel']>;
  AgentDefinitionsScreen: ComponentType<SlotTypes['AgentDefinitionsScreen']>;
  ChatImage: ComponentType<SlotTypes['ChatImage']>;
  DiffPanel: ComponentType<SlotTypes['DiffPanel']>;
  ImageInspector: ComponentType<SlotTypes['ImageInspector']>;
  MermaidPreview: ComponentType<SlotTypes['MermaidPreview']>;
  ModelRoles: ComponentType<SlotTypes['ModelRoles']>;
  NotesPanel: ComponentType<SlotTypes['NotesPanel']>;
  ProjectActionDialog: ComponentType<SlotTypes['ProjectActionDialog']>;
  ProjectFileLink: ComponentType<SlotTypes['ProjectFileLink']>;
  SessionActionDialog: ComponentType<SlotTypes['SessionActionDialog']>;
  SessionControls: ComponentType<SlotTypes['SessionControls']>;
  SurfaceGallery: ComponentType<SlotTypes['SurfaceGallery']>;
  SurfaceReference: ComponentType<SlotTypes['SurfaceReference']>;
  TerminalView: ComponentType<SlotTypes['TerminalView']>;
  ToolPreview: ComponentType<SlotTypes['ToolPreview']>;
  ToolsPanel: ComponentType<SlotTypes['ToolsPanel']>;
  UpdatesButton: ComponentType<SlotTypes['UpdatesButton']>;
  UsageSummary: ComponentType<SlotTypes['UsageSummary']>;
  Composer: ComponentType<{
    read: SlotTypes['TranscriptRead']; voice: ReactNode; voiceTrigger: ReactNode; voiceLabel?: string;
    outputRate: () => number | undefined; signal: SlotTypes['VoiceSignal'] | null; rotateWords: boolean;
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
    transcriptReady: boolean; onSignal: (voice: SlotTypes['VoiceSignal'] | null) => void;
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
