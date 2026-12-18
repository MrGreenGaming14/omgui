import {createElement, type ReactNode} from 'react';
import {SlotContext, type RendererSlots} from '../shared/slots';

export function registerSlots(slots: RendererSlots) {
  return function WorkspaceSlots({children}: {children: ReactNode}) {
    return createElement(SlotContext, {value: slots}, children);
  };
}
