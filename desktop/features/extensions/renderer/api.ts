import type {ReactNode} from 'react';
import type {SlotPoint} from '../shared/api';

export interface ExtensionSlotProps {
  slot: SlotPoint;
  sessionId: string;
  empty?: ReactNode;
  notice?: {role: string; text: string};
}
