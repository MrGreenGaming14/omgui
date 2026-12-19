import type {DesktopHandle} from '../../../app/host/api';
import type {Request} from '../../../app/shared/request';

export interface HostExtension<Native = never> {
  id: string;
  register(handle: DesktopHandle, native: Native, dataDir: string): void;
  webRequests: readonly Request<unknown[]>[];
}
