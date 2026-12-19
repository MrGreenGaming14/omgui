import type {ComponentType} from 'react';
import type {ChatImageProps} from '../../images/renderer/api';
import type {SessionControlsProps} from '../../session-controls/shared/api';
import {createSlots, type SharedSlots} from '../../../ui/slots';

import type {GlowPort} from '../../preferences/renderer/api';

export interface ComposerSlots extends GlowPort, Pick<SharedSlots, 'MessageContent'> {
  ChatImage: ComponentType<ChatImageProps>;
  MobileChanges: ComponentType<{session: string; project: string; branch?: string}>;
  SessionControls: ComponentType<SessionControlsProps>;
}

export const {SlotContext, useSlots, provide: provideComposer} = createSlots<ComposerSlots>();
