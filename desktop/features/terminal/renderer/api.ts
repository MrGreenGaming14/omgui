export {paintTerminalRange} from './terminalOutputText';
export {parseTerminalOutput} from './terminalPalette';

export interface TerminalViewProps {
  text: string;
  label: string;
}

export interface TerminalOutput {
  text: string;
  spans?: readonly TerminalSpan[];
}

export type TerminalSpan = {start: number; end: number; fg?: string; bg?: string; emphasis: number};
