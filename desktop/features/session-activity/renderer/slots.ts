import {createSlots} from '../../../ui/slots';
import type {ComponentType} from 'react';
import type {SharedSlots} from '../../../ui/slots';
import type {FullOutputActionProps} from '../../full-output/renderer/api';

interface Slots extends Pick<SharedSlots, 'MessageContent'> {
  FullOutputAction: ComponentType<FullOutputActionProps>;
}

export const {useSlots, provide: provideSessionActivity} = createSlots<Slots>();
