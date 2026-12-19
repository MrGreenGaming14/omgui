import type {TileEvent, TileNode, TileState} from './api';
import type {ExtensionRpcParams, HostRpcParams, RpcRequest} from '../../extensions/shared/api';

export type WorkerCall = {key: string} & (
  | {request: RpcRequest<HostRpcParams>}
  | {command: string}
);

export interface Render extends TileState {
  initialize?: ExtensionRpcParams['initialize'];
  revision?: string;
  reply?: {kind: 'effect_result'; id: string; value: unknown};
  instance: string;
  source: string;
  sessionRead: boolean;
  event: TileEvent | null;
}

export type Request = Render | {release: string};
export type Result = {node: TileNode; persist?: unknown; calls?: WorkerCall[]} | {error: string};
