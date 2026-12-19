import type {Request} from './request';

export type Channels<Api> = {
  [K in keyof Api & string]: Api[K] extends (...args: infer Args) => infer Result ? Request<Args, Result, K> : never;
};

export interface IpcRegistry {}
