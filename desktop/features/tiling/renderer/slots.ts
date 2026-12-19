import {createSlots} from '../../../ui/slots';
import type {ProfileEditor} from '../../profiles/renderer/api';

import type {ComponentType} from 'react';
import type {UnavailableTileProps} from '../../user-tiles/renderer/api';

interface Slots {
  UnavailableTile: ComponentType<UnavailableTileProps>;
  useProfileEditor(): ProfileEditor;
  attachTheme(root: HTMLElement): () => void;
}

export const {useSlots, provide: provideTiling} = createSlots<Slots>();
