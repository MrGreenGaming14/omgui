import {createSlots} from '../../../ui/slots';
import type {SharedSlots} from '../../../ui/slots';

import type {ComponentType} from 'react';
import type {GrantPromptProps} from '../../extensions/renderer/api';

type Slots = Pick<SharedSlots, 'MessageContent'> & {GrantPrompt: ComponentType<GrantPromptProps>};

export const {useSlots, provide: provideUserTiles} = createSlots<Slots>();
