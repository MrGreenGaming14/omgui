import {TerminalOutput as OutputView} from './TerminalPanel';

export const TerminalOutput = OutputView;
export type TerminalOutput = import('./terminalPalette').TerminalOutput;
export {TerminalPanel} from './TerminalPanel';
export {paintTerminalRange} from './terminalOutputText';
export {parseTerminalOutput} from './terminalPalette';
