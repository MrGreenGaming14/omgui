import type {ComponentType} from 'react';
import type {TerminalViewProps} from '../../terminal/renderer/api';
import {createSlots} from '../../../ui/slots';

export const {useSlots, provide: provideRemoteShell} = createSlots<{TerminalView: ComponentType<TerminalViewProps>}>();
