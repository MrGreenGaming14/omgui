import {createSlots} from '../../../ui/slots';
import type {SharedSlots} from '../../../ui/slots';

type Slots = Pick<SharedSlots, 'MessageContent'>;

export const {useSlots, provide: provideUserTiles} = createSlots<Slots>();
