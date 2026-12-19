import {hostClient} from './client';
import type {HostApi} from '../app/shared/api';
import {useMediaQuery} from '@astryxdesign/core/hooks';

const compact = '(width < 52rem)';
const landscapePhone = '(pointer: coarse) and (width < 64rem) and (height <= 31.25rem)';

export function isMobileBrowser(compact: boolean, host: HostApi['host']) {
  return compact && host === 'browser';
}

export function compactQuery(host: HostApi['host']) {
  return host === 'desktop' ? compact : `${compact}, ${landscapePhone}`;
}

export function useCompact() {
  return useMediaQuery(compactQuery(hostClient().host));
}

export function useMobileBrowser() {
  return isMobileBrowser(useCompact(), hostClient().host);
}

export function useTabletSidebar() {
  return isMobileBrowser(useMediaQuery('(43.75rem <= width < 52rem) and (height > 31.25rem)'), hostClient().host);
}
