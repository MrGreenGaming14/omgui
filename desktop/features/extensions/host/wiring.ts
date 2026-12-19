import type {DesktopHandle} from '../../../app/host/api';
import type {HostExtension} from './api';
import type {Combined} from '../shared/wiring';
import {extensionRegistry} from '../shared/api';
export {registerExtensionSettings, type ExtensionSettingsNative} from './grants';
export {frameEntry, registerFrameProtocol} from './frames';

export function extensionHosts<T extends HostExtension>(extensions: readonly T[]) {
  type Native = Combined<Parameters<T['register']>[1]>;
  return {
    webRequests: extensions.flatMap(extension => extension.webRequests),
    register(handle: DesktopHandle, native: Native, dataDir: string) {
      for (const extension of extensions as readonly HostExtension<Native>[]) {
        extension.register((request, invoke) => handle(request, (owner, ...args) => {
          if (!extensionRegistry.isEnabled(extension.id)) throw new Error('Extension disabled: ' + extension.id);
          return invoke(owner, ...args);
        }), native, dataDir);
      }
    },
  };
}

export {workerBroker} from './broker';
