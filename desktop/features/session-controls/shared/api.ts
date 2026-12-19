import type {SessionChatMode} from '../../sessions/shared/api';

export type SessionControlSelection =
  | {kind: 'model' | 'role' | 'effort' | 'permission'; value: string}
  | {kind: 'mode'; value: SessionChatMode}
  | {kind: 'resetModel'};

export interface SessionControlState {
  harness: string;
  model: string | null;
  role: string | null;
  effort: string | null;
  effortSupported: boolean;
  mode: SessionChatMode;
  planRequiresAsk: boolean;
  planUnavailable: string | null;
  permission: string | null;
  delegatedAccess: string | null;
  models: {id: string; name: string; efforts: string[]}[];
  roles: string[];
  roleModels: Record<string, {model: string; effort: string | null}>;
  permissions: string[];
  bound: boolean;
  modelPending: boolean;
  permissionOnResume: boolean;
  modelUnavailable: string | null;
  rolesUnavailable: string | null;
}

export interface SessionControlsApi {
  sessionControls(session: string | null, harness: string | null, catalog: boolean, project?: string | null): Promise<SessionControlState>;
  sessionControlsSet(session: string, selection: SessionControlSelection): Promise<string | null>;
}

export interface ModelCatalogApi {
  modelsSettingsStamp(project?: string | null): Promise<string>;
}
