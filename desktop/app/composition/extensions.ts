import {extensionSettingsRequests, registerBundledExtensions} from '../../features/extensions/shared/wiring';
import {jamExtension} from '../../features/jam/shared/wiring';
import {CORE_TILES} from '../../features/tiling/shared/api';
import type {Request} from '../shared/request';

const bundledExtensions = [jamExtension];
export const extensionRequests = {...extensionSettingsRequests, ...registerBundledExtensions(bundledExtensions, CORE_TILES)};
export type ExtensionApi = {
  [K in keyof typeof extensionRequests]: (typeof extensionRequests)[K] extends Request<infer Args, infer Result>
    ? (...args: Args) => Result : never;
};
