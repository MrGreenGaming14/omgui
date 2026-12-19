import type {HostApi} from '../app/shared/api';

declare const window: Window & {readonly omgui: unknown};

export function rendererClient<Api>(): Api {
  return window.omgui as Api;
}

export const hostClient = rendererClient<HostApi>;
