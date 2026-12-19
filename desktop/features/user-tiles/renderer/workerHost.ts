import type {Render, Result, WorkerCall} from '../shared/protocol';
import {rpcResult, type RpcResponse} from '../../extensions/shared/api';

export interface WorkerPort {
  active(): boolean;
  session: string | null;
  rpc(frame: string): Promise<RpcResponse>;
  execute(session: string, command: string): Promise<unknown>;
  subscribed(): void;
}

async function forward(call: WorkerCall, port: WorkerPort, gesture: boolean) {
  function execute(command: unknown, target: string | null) {
    if (!gesture || !target || typeof command !== 'string' || target !== port.session) {
      throw new Error('A tile command requires a user gesture and an active session');
    }
    return port.execute(target, command);
  }
  if ('command' in call) return execute(call.command, port.session);
  const {request} = call;
  if (request.method === 'exec.request') {
    const {session, invocation} = request.params;
    return execute((invocation as {cmd?: unknown} | null)?.cmd, session);
  }
  if (request.method === 'sessions.send' && request.params.session === '' && port.session) request.params.session = port.session;
  const result = rpcResult(request, await port.rpc(JSON.stringify(request)));
  if (request.method === 'sessions.subscribe' || request.method === 'storage.files.watch') port.subscribed();
  return result;
}

export class WorkerHost {
  private worker?: Worker;
  private queue = Promise.resolve();
  private readonly create: () => Worker;

  constructor(create = () => new Worker('./tile-host.worker.js')) {
    this.create = create;
  }

  async render(input: Render, deadline = 2_000, port?: WorkerPort) {
    let result = await this.enqueue(input, deadline);
    let persist = result.persist;
    let remaining = 64;
    let gesture = input.event?.kind === 'press' || input.event?.kind === 'submit';
    // Meter each SES turn independently. Waiting for RPC/review must not hold
    // the shared worker queue or count against another tile's deadline.
    const pending = result.calls;
    while (pending?.length) {
      if (!port?.active() || --remaining < 0) throw new Error('Tile RPC cancelled or limit exceeded');
      const call = pending.shift()!;
      let value: unknown;
      try {
        value = await forward(call, port, gesture);
      } catch (error) {
        value = {ok: false, error: error instanceof Error ? error.message : String(error)};
      }
      if (!port.active()) throw new Error('Tile released during RPC');
      gesture = false;
      result = await this.enqueue({...input, event: null, events: undefined,
        reply: {kind: 'effect_result', id: call.key, value}}, deadline);
      if (result.persist !== undefined) persist = result.persist;
      if (result.calls) {
        if (pending.length + result.calls.length > remaining) throw new Error('Tile RPC limit exceeded');
        pending.push(...result.calls);
      }
    }
    return {node: result.node, persist};
  }

  private enqueue(input: Render, deadline: number) {
    const result = this.queue.then(() => this.request(input, deadline));
    this.queue = result.then(() => {}, () => {});
    return result;
  }

  release(instance: string) {
    this.queue = this.queue.then(() => this.worker?.postMessage({release: instance}));
  }

  private request(input: Render, deadline: number) {
    const worker = this.worker ??= this.create();
    return new Promise<Extract<Result, {node: unknown}>>((resolve, reject) => {
      const stop = (message: string) => {
        clearTimeout(timer);
        worker.terminate();
        this.worker = undefined;
        reject(new Error(message));
      };
      const timer = setTimeout(() => stop('Tile exceeded execution deadline'), deadline);
      worker.onerror = error => stop(error.message);
      worker.onmessage = ({data}: MessageEvent<Result>) => {
        clearTimeout(timer);
        worker.onmessage = null;
        worker.onerror = null;
        if ('error' in data) reject(new Error(data.error));
        else resolve(data);
      };
      worker.postMessage(input);
    });
  }
}

export const workerHost = new WorkerHost();

export async function preview(source: string, sessionRead: boolean) {
  const result = await workerHost.render({source, sessionRead, instance: '', event: null, saved: null, snapshot: null});
  return result.node;
}
