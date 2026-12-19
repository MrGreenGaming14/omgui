export interface TerminalApi {
  terminalStart(session: string, handle: string, project: string): Promise<TerminalSnapshot>;
  terminalRead(session: string, handle: string): Promise<TerminalSnapshot>;
  terminalSubmit(session: string, handle: string, command: string): Promise<void>;
  terminalStop(session: string, handle: string): Promise<void>;
}

export type TerminalSnapshot = {
  state: 'running' | 'exited' | 'cancelled';
  output: string;
  truncated: boolean;
  message?: string;
};

const commandLimit = 16 * 1024;
export const terminalOutputLimit = 64 * 1024;

export function assertTerminalCommand(command: unknown): asserts command is string {
  if (typeof command !== 'string' || !command.trim()) throw new Error('Enter a command to run.');
  if (command.length > commandLimit) throw new Error('Command is too long.');
  if (/[\x00-\x08\x0a-\x1f\x7f-\x9f\u2028\u2029]/.test(command)) {
    throw new Error('Run one line at a time. Remove line breaks and control characters.');
  }
}
