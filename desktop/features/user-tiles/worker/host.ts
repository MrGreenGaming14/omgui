import type {HostRpcParams, RpcRequest} from '../../extensions/shared/api';
import type {Json} from '../../../app/shared/validation';
import type {WorkerCall} from '../shared/protocol';

let sequence = 0;

// The SES result has already crossed tileData's descriptor-only JSON copy.
// The authoritative decoder is Request<HostCall> in the application host.
export function hostCall(effect: Json, owner: string): WorkerCall {
  const id = ++sequence;
  const key = String(effect.req ?? effect.method ?? effect.effect);
  function call(method: keyof HostRpcParams, params: HostRpcParams[keyof HostRpcParams]): WorkerCall {
    return {key, request: {jsonrpc: '2.0', id, method, params} as RpcRequest<HostRpcParams>};
  }
  switch (effect.effect) {
    case 'rpc': return call(effect.method as keyof HostRpcParams, effect.params as HostRpcParams[keyof HostRpcParams]);
    case 'task':
    case 'shell': return {key, command: String(effect.cmd)};
    case 'read_file': return call('storage.files.read', {path: String(effect.path)});
    case 'prompt': return call('sessions.send', {session: '', by: owner, text: String(effect.text)});
    case 'notify': return call('ui.pushState', {tile: owner, state: {notification: effect.text}});
    default: throw new Error(`Unsupported tile effect: ${effect.effect}`);
  }
}
