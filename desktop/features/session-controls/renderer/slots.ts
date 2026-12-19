import {createSlots} from '../../../ui/slots';
import type {SharedSlots} from '../../../ui/slots';

type Slots = Pick<SharedSlots, 'SheetTitle'>;

export const {useSlots, provide: provideSessionControls} = createSlots<Slots>();
