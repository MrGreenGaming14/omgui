import type {Render, Result} from '../shared/protocol';

export class WorkerHost {
  private worker?: Worker;
  private queue = Promise.resolve();
  private readonly create: () => Worker;

  constructor(create = () => new Worker('./tile-host.worker.js')) {
    this.create = create;
  }

  render(input: Render, deadline = 2_000) {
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
