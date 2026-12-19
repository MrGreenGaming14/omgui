import {createContext, createElement, useContext, type ComponentType, type ReactNode} from 'react';
import type {FullOutputRef, PendingDecision, TranscriptActivity} from '../app/shared/api';

export type SidebarPage = 'Usage' | 'Updates' | 'Configs' | 'Settings' | 'Accounts';

export interface MobileActions {
  openPage: (page: SidebarPage) => void;
  manageTiles: () => void;
  openCommands: () => void;
  openRules: () => void;
}

export function createSlots<Slots extends object>() {
  const SlotContext = createContext<Slots | null>(null);
  function useSlots(): Slots {
    const slots = useContext(SlotContext);
    if (!slots) throw new Error('useSlots requires a WorkspaceSlots provider');
    return slots;
  }
  function provide(slots: Slots, children: ReactNode) {
    return createElement(SlotContext, {value: slots}, children);
  }
  return {SlotContext, useSlots, provide};
}

export interface SharedSlots {
  DecisionCards: ComponentType<{
    decisions: readonly PendingDecision[]; onAnswer: (id: string, values: string[], reason: string) => Promise<void>;
  }>;
  Elapsed: ComponentType<{startedAt: number}>;
  FullOutputAction: ComponentType<{sessionId?: string; output?: FullOutputRef}>;
  MessageContent: ComponentType<{
    role: string; text: string; sessionId?: string; activity?: TranscriptActivity;
    autoExpandPreview?: boolean; fullActivity?: boolean; working?: boolean; streaming?: boolean;
  }>;
  SheetTitle: ComponentType<{title: string; close: () => void}>;
}

export const {useSlots, provide: provideShared} = createSlots<SharedSlots>();
