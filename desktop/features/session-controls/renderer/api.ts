import type {SessionControlState, SessionControlSelection} from '../shared/api';

export {modelErrorText} from './modelError';
export {applyModelChoice} from './SessionControls';
export {invalidateModelCatalog} from './sessionCatalog';

export interface ComposerControlAccess {
  session: string | null;
  project: string | null;
  state: SessionControlState;
  model: string | null;
  role: string | null;
  effort: string | null;
  efforts: readonly string[];
  disabled: boolean;
  select: (kind: ControlKind, value: string, modelEffort?: string) => Promise<boolean>;
}

export type ControlKind = Exclude<SessionControlSelection['kind'], 'resetModel'>;

export interface SessionControlsProps {
  session: string | null;
  harness: string | null;
  project?: string | null;
  workspaceRevision?: number;
  onControlAccess?: (access: ComposerControlAccess | undefined) => void;
  onModelReady: (ready: boolean) => void;
  resume?: () => Promise<boolean>;
  resuming: boolean;
  sending: boolean;
  settingsHost: HTMLElement;
}
