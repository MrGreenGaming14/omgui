import type {Request} from './request';

export type Channels<Api> = {
  [K in keyof Api & string]: Api[K] extends (...args: infer Args) => unknown ? Request<Args, K> : never;
};

export interface IpcRegistry {}
