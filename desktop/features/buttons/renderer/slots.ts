import {createSlots} from '../../../ui/slots';
import type {ProfileEditor} from '../../profiles/renderer/api';

interface Slots {
  useProfileEditor(): ProfileEditor;
}

export const {useSlots, provide: provideButtons} = createSlots<Slots>();
