import type {SessionStartResult, HarnessChoice} from '../../../app/shared/api';

export type SessionExportFormat = 'native' | 'xml';

export interface SessionImportResult {
  id: string;
}

interface SessionExportResult {
  path: string;
}

export interface SessionsApi {
  importSession(): Promise<SessionImportResult | null>;
  exportSession(id: string, format: SessionExportFormat): Promise<SessionExportResult | null>;
}

export type SessionChatMode = 'normal' | 'plan';

export interface SessionLaunchChoices {
  model?: string;
  role?: string;
  effort?: string;
  mode?: SessionChatMode;
  permission?: string;
}

export interface SessionActionsApi {
  renameSession(id: string, title: string): Promise<void>;
  moveSession(id: string, project: string | null): Promise<void>;
  deleteSession(id: string): Promise<void>;
}

export interface SessionLaunchApi {
  harnesses(target?: 'omp2'): Promise<HarnessChoice[]>;
  onHarnessesChanged(listener: () => void): () => void;
  startSession(harness: string, choices?: SessionLaunchChoices, project?: string): Promise<SessionStartResult>;
}
