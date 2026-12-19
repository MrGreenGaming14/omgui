import type {ReactNode} from 'react';
import type {ExtensionState, SlotPoint} from '../shared/api';

export interface ExtensionSlotProps {
  slot: SlotPoint;
  sessionId: string;
  empty?: ReactNode;
  notice?: {role: string; text: string};
}

export interface GrantPromptProps {
  state: ExtensionState;
  onGrant(): void;
  onRevoke(): void;
  busy?: boolean;
}
