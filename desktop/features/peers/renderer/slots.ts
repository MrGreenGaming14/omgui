import {createSlots} from '../../../ui/slots';
import type {ComponentType} from 'react';
import type {SharedSlots} from '../../../ui/slots';
import type {DecisionCardsProps} from '../../decisions/renderer/api';

interface Slots extends Pick<SharedSlots, 'MessageContent'> {
  DecisionCards: ComponentType<DecisionCardsProps>;
}

export const {useSlots, provide: providePeers} = createSlots<Slots>();
