import {useCallback, useState} from 'react';

export function usePaneSlot(onAttach?: () => void) {
  const [host] = useState(() => document.createElement('div'));
  const attach = useCallback((slot: HTMLElement | null) => {
    if (!slot) return;
    slot.appendChild(host);
    onAttach?.();
    return () => {
      if (host.parentNode === slot) host.remove();
    };
  }, [host, onAttach]);
  return {host, attach};
}
