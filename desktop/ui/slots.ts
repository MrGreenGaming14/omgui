import {createContext, createElement, useContext, type ComponentType, type ReactNode} from 'react';
import type {MessageActivity} from '../app/shared/api';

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
  Elapsed: ComponentType<{startedAt: number}>;
  MessageContent: ComponentType<{
    role: string; text: string; sessionId?: string; activity?: MessageActivity;
    autoExpandPreview?: boolean; fullActivity?: boolean; working?: boolean; streaming?: boolean;
  }>;
  SheetTitle: ComponentType<{title: string; close: () => void}>;
}
