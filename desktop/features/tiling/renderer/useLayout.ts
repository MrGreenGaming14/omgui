import {client} from './client';
import {useCallback, useEffect, useLayoutEffect, useRef, useState} from 'react';
import {decodeLayout, defaultLayout} from '../shared/layout';
import type {LayoutState} from '../shared/api';
import {updateLayout, type LayoutAction, type LayoutSnapshot} from './model';

export function useLayout() {
  const [snapshot, setSnapshot] = useState<LayoutSnapshot>();
  const sent = useRef<LayoutState>(undefined);
  const layout = snapshot?.layout;

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      let loaded: LayoutState;
      try {
        loaded = decodeLayout(await client().loadLayout());
      } catch {
        loaded = defaultLayout();
      }
      if (cancelled || sent.current) return;
      sent.current = loaded;
      setSnapshot(current => current ?? {layout: loaded, dirty: false});
    })();
    return () => { cancelled = true; };
  }, []);

  useLayoutEffect(() => {
    if (!layout || layout === sent.current) return;
    sent.current = layout;
    void client().saveLayout(layout).catch(error => {
      if (sent.current === layout) console.warn('Could not save the pane layout.', error);
    });
  }, [layout]);

  const dispatch = useCallback((action: LayoutAction) => {
    setSnapshot(current => current && updateLayout(current, action));
  }, []);
  const replaceLayout = useCallback((layout: LayoutState) => {
    setSnapshot({layout, dirty: false});
  }, []);
  return {snapshot, dispatch, replaceLayout};
}
