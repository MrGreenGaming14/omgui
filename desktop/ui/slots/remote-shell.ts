import type {ComponentType} from 'react';
import type {TerminalViewProps} from '../../features/terminal/renderer/api';
import {createSlots} from '../slots';

export const {useSlots, provide: provideRemoteShell} = createSlots<{TerminalView: ComponentType<TerminalViewProps>}>();
