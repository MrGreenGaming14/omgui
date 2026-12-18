import {useCallback, useEffect, useRef, useState, type RefObject} from 'react';

export const POLL_MS = 1_500;
export type PollTarget = RefObject<HTMLElement | null>;
type DomainLoader<T> = (isCurrent: () => boolean, revision: string | null) => Promise<T | null> | undefined;

export function useDomainResource<T>(load: DomainLoader<T> | null,
  poll?: PollTarget, policy?: RefObject<(() => void) | null> | (() => Promise<string>)) {
  const stamp = typeof policy === 'function' ? policy : undefined;
  const deferred = typeof policy === 'object' ? policy : undefined;
  const [state, setState] = useState<{load: typeof load; value?: T; error?: string}>();
  const [refresh, setRefresh] = useState(0);
  const generation = useRef(0);
  const revision = useRef<string | null>(null);
  const setValue = useCallback((next: T) => {
    generation.current++;
    if (stamp) {
      revision.current = next && typeof next === 'object' && 'stamp' in next && typeof next.stamp === 'string' ? next.stamp : null;
    } else {
      revision.current = next && typeof next === 'object' && 'revision' in next && typeof next.revision === 'string' ? next.revision : null;
    }
    setState({load, value: next});
  }, [load, stamp]);
  useEffect(() => {
    if (!load) return;
    let active = true;
    let reading = false;
    const refreshGeneration = generation.current;
    const visible = () => !poll || poll.current?.ownerDocument.hidden === false;
    const read = async () => {
      if (reading || !visible()) return;
      reading = true;
      const started = generation.current;
      const isCurrent = () => active && started === generation.current && (!!deferred || visible());
      try {
        if (stamp && started !== refreshGeneration && (revision.current === await stamp() || !isCurrent())) return;
        const request = load(isCurrent, started === refreshGeneration ? null : revision.current);
        if (!request) return;
        const next = await request;
        if (!isCurrent() || next === null) return;
        setValue(next);
      } catch (cause) {
        if (!isCurrent()) return;
        generation.current++;
        if (!stamp) revision.current = null;
        setState(current => ({load, value: current?.load === load ? current.value : undefined, error: String(cause)}));
      } finally { reading = false; }
    };
    if (deferred && !visible()) deferred.current = read;
    else void read();
    const timer = poll && !deferred ? setInterval(read, POLL_MS) : undefined;
    return () => {
      active = false;
      if (deferred) deferred.current = null;
      clearInterval(timer);
    };
  }, [load, poll, deferred, refresh, setValue, stamp]);
  return {
    value: state?.load === load ? state.value : undefined,
    error: state?.load === load ? state.error : undefined,
    reload: () => setRefresh(current => current + 1),
    setValue,
  };
}
