import {useMediaQuery} from '@astryxdesign/core/hooks';

const compact = '(width < 52rem)';
const landscapePhone = '(pointer: coarse) and (width < 64rem) and (height <= 31.25rem)';

export function useCompact() {
  return useMediaQuery(window.omgui.webAccess ? compact : `${compact}, ${landscapePhone}`);
}

export function useMobileWeb() {
  return useCompact() && !window.omgui.webAccess;
}

export function useTabletSidebar() {
  return useMediaQuery('(43.75rem <= width < 52rem) and (height > 31.25rem)') && !window.omgui.webAccess;
}
