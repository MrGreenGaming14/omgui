import {createContext, useContext} from 'react';

export interface RendererSlots {}

export const SlotContext = createContext<RendererSlots | null>(null);

export function useSlots() {
  return useContext(SlotContext)!;
}
