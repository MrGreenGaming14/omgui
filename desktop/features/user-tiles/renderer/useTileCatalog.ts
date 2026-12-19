import {useCallback, useEffect, useRef, useState} from 'react';
import type {UserTileCatalog} from '../shared/api';
import {client} from './client';

type TileCatalog = Pick<UserTileCatalog, 'definitions' | 'unavailable' | 'notices'> & {status: 'loading' | 'ready' | 'error'};
const tileRefreshMs = 1_000;

export function useTileCatalog() {
  const [tileCatalog, setTileCatalog] = useState<TileCatalog>({status: 'loading', definitions: [], unavailable: [], notices: []});
  const tileRequest = useRef(0);
  const tileRevision = useRef<string | null>(null);

  const reloadTiles = useCallback(async () => {
    const request = ++tileRequest.current;
    try {
      const catalog = await client().userTiles(tileRevision.current);
      if (catalog && request === tileRequest.current) {
        tileRevision.current = catalog.revision;
        const {definitions, unavailable, notices} = catalog;
        setTileCatalog({status: 'ready', definitions, unavailable, notices});
      }
    } catch (error) {
      if (request === tileRequest.current) {
        tileRevision.current = null;
        setTileCatalog(current => current.status === 'error' ? current : {status: 'error', definitions: [], unavailable: [], notices: []});
      }
      throw error;
    }
  }, []);
  const retryTiles = useCallback(() => { void reloadTiles().catch(() => {}); }, [reloadTiles]);

  useEffect(() => {
    if (client().host === 'browser') {
      const refresh = () => { if (document.visibilityState === 'visible') void reloadTiles().catch(() => {}); };
      refresh();
      window.addEventListener('omgui-workspace-changed', refresh);
      window.addEventListener('focus', refresh);
      document.addEventListener('visibilitychange', refresh);
      return () => {
        window.removeEventListener('omgui-workspace-changed', refresh);
        window.removeEventListener('focus', refresh);
        document.removeEventListener('visibilitychange', refresh);
        tileRequest.current++;
      };
    }
    let timer: number | undefined;
    let disposed = false;
    async function refresh() {
      try {
        await reloadTiles();
      } catch {
      } finally {
        if (!disposed) timer = window.setTimeout(() => void refresh(), tileRefreshMs);
      }
    }
    void refresh();
    return () => {
      disposed = true;
      window.clearTimeout(timer);
      tileRequest.current++;
    };
  }, [reloadTiles]);
  return {tileCatalog, retryTiles, reloadTiles};
}
