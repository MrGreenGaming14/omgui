import {useMediaQuery} from '@astryxdesign/core/hooks';

const compact = '(width < 52rem)';
const landscapePhone = '(pointer: coarse) and (width < 64rem) and (height <= 31.25rem)';

export function useCompact() {
  return useMediaQuery(window.omgui.host === 'desktop' ? compact : `${compact}, ${landscapePhone}`);
}

export function useMobileWeb() {
  return useCompact() && window.omgui.host === 'web';
}

export function useTabletSidebar() {
  return useMediaQuery('(43.75rem <= width < 52rem) and (height > 31.25rem)') && window.omgui.host === 'web';
}
