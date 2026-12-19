export type RemoteShellState = 'connecting' | 'running' | 'exited' | 'failed';

interface RemoteShellRow { id: string; host: string; state: RemoteShellState; message: string | null }

export interface RemoteHostKey {
  id: string; host: string; hostname: string; port: number; keyType: string; fingerprint: string; changed: boolean;
}

export interface RemoteShellOverview {
  hosts: string[];
  problems: string[];
  shells: RemoteShellRow[];
  hostKeys: RemoteHostKey[];
}

export interface RemoteShellRead {
  state: RemoteShellState;
  message: string | null;
  output: string;
  cursor: number;
  truncated: boolean;
}

export type RemoteShellKey = 'interrupt' | 'eof';

export interface RemoteShellApi {
  remoteShellState(): Promise<RemoteShellOverview>;
  remoteShellOpen(host: string): Promise<string>;
  remoteShellRead(id: string, cursor: number): Promise<RemoteShellRead>;
  remoteShellSubmit(id: string, command: string): Promise<void>;
  remoteShellKey(id: string, key: RemoteShellKey): Promise<void>;
  remoteShellClose(id: string): Promise<void>;
  remoteShellAnswerHostKey(prompt: string, trust: boolean): Promise<void>;
}

export const shellGestures = {
  'remote-shell': [
    'remoteShellOpen', 'remoteShellSubmit', 'remoteShellKey', 'remoteShellAnswerHostKey',
  ],
} as const;
