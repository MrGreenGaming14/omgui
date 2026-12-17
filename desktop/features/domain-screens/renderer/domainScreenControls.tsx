import {useEffect, useId, useMemo, useRef, useState, type ReactNode, type RefObject} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {VStack} from '@astryxdesign/core/Layout';
import {Heading, Text} from '@astryxdesign/core/Text';
import type {ModelCatalog} from '../shared/domainScreens';
import {setLaunchModelChoice} from '../../session-controls/renderer/api';

export type SessionTarget = {session: string | null; harness: string | null; project?: string | null};
let queuedCatalog: Promise<ModelCatalog> | undefined;
export function loadCatalog() {
  return queuedCatalog ??= Promise.resolve().then(() => {
    queuedCatalog = undefined;
    return window.omgui.modelsCatalog();
  });
}

export function Screen({title, children, embedded = false, ref}: {
  title: string; children: ReactNode; embedded?: boolean; ref?: RefObject<HTMLElement | null>;
}) {
  const body = <><Heading level={2}>{title}</Heading>{children}</>;
  return embedded ? body : <VStack ref={ref} className="preferences-panel standalone-domain" gap={3} role="region" aria-label={title}>{body}</VStack>;
}

export function Feedback({error, notice}: {error?: string; notice?: string}) {
  return <>{error && <Text as="p" role="alert" className="preferences-error">{error}</Text>}
    {notice && <Text as="p" role="status">{notice}</Text>}</>;
}

export function ResourceStatus({error, reload, loading}: {error?: string; reload: () => void; loading: boolean}) {
  if (error) return <><Feedback error={error} /><Button label="Retry" size="sm" onClick={reload} /></>;
  return loading ? <Text as="p" role="status">Loading…</Text> : null;
}

export function useApplyModel({session, harness, project}: SessionTarget) {
  const [notice, setNotice] = useState<string>();
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  useEffect(() => { setNotice(undefined); setError(undefined); }, [session, harness, project]);
  return {
    notice, error, busy, enabled: harness === 'omp',
    async apply(kind: 'model' | 'role', value: string) {
      if (harness !== 'omp' || busy) return;
      setBusy(true);
      setError(undefined);
      setNotice(undefined);
      try {
        if (session) {
          const warning = await window.omgui.sessionControlsSet(session, {kind, value});
          setNotice(warning ?? `Selected ${value} for the current session.`);
        } else {
          setLaunchModelChoice(harness, kind, value, project);
          setNotice(`Selected ${value} for the next omp session.`);
        }
      } catch (cause) { setError(String(cause)); }
      finally { setBusy(false); }
    },
  };
}

export function ModelSelectors({value, placeholder, onChange}: {
  value: string; placeholder: string; onChange: (value: string) => void;
}) {
  const id = useId();
  const [catalog, setCatalog] = useState<ModelCatalog>();
  const requested = useRef(false);
  const openOnArrival = useRef<HTMLInputElement | null>(null);
  useEffect(() => {
    const input = openOnArrival.current;
    openOnArrival.current = null;
    if (catalog && input?.matches(':enabled:focus') && input.ownerDocument.defaultView?.navigator.userActivation.isActive) {
      input.showPicker();
    }
  }, [catalog]);
  const suggestions = useMemo(() => <datalist id={id}>
    {catalog?.roles.map(({role}) => <option key={`@${role}`} value={`@${role}`} />)}
    {catalog?.models.map(({selector}) => <option key={selector} value={selector} />)}
  </datalist>, [catalog, id]);
  return <>
    <label>Model selectors<input value={value} list={id} placeholder={placeholder}
      onFocus={() => {
        if (requested.current) return;
        requested.current = true;
        void loadCatalog().then(setCatalog, () => {
          requested.current = false;
          openOnArrival.current = null;
        });
      }}
      onKeyDown={event => {
        if (event.key === 'Enter') {
          event.preventDefault();
          return;
        }
        openOnArrival.current = !catalog && !value && event.key === 'ArrowDown' ? event.currentTarget : null;
      }}
      onBlur={() => { openOnArrival.current = null; }}
      onChange={event => onChange(event.currentTarget.value)} /></label>
    {suggestions}
  </>;
}

export function splitSelectors(value: string) {
  return value.split(/[\n,]/).map(item => item.trim()).filter(Boolean);
}
