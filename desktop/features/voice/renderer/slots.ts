import {createSlots} from '../../../ui/slots';
import type {GlowPort} from '../../preferences/renderer/api';
import type {SharedSlots} from '../../../ui/slots';

type Slots = GlowPort & Pick<SharedSlots, 'Elapsed'>;

export const {useSlots, provide: provideVoice} = createSlots<Slots>();
