import type {Request} from '../../../app/shared/request';
import {extensionRegistry, type ExtensionManifest} from './api';

export type Combined<T> = (T extends unknown ? (part: T) => void : never) extends (part: infer All) => void ? All : never;

interface SharedExtension {
  manifest: ExtensionManifest;
  requests: Record<string, Request<unknown[]>>;
}

export function registerBundledExtensions<T extends SharedExtension>(extensions: readonly T[], coreTiles: readonly string[]) {
  const requests: SharedExtension['requests'] = Object.create(null);
  for (const {manifest, requests: channels} of extensions) {
    extensionRegistry.register(manifest, coreTiles);
    for (const [name, request] of Object.entries(channels)) {
      if (Object.hasOwn(requests, name)) throw new Error('Duplicate extension request: ' + name);
      requests[name] = request;
    }
  }
  return requests as Combined<T['requests']>;
}
