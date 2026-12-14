import {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Switch} from '@astryxdesign/core/Switch';
import {Heading, Text} from '@astryxdesign/core/Text';
import type {WebState, WebStatus} from '../shared/webAccess';
import {qrPath} from './webQr';

const statusText: Partial<Record<WebStatus, string>> = {
  starting: 'Starting the web app…',
  waiting: 'Waiting for Tailscale. Oh My GUI keeps trying while it runs.',
  paused: 'Paused while Tailscale settings change. The web app resumes once Tailscale is ready.',
  stopping: 'Turning off the web app…',
};

function errorMessage(error: unknown): string {
  const text = error instanceof Error && error.message ? error.message : String(error);
  return text.replace(/^Error invoking remote method '[^']+': (?:Error: )?/, '');
}

function Qr({url}: {url: string}) {
  const code = useMemo(() => qrPath(url), [url]);
  return <svg className="web-app-qr" viewBox={`0 0 ${code.size} ${code.size}`} role="img" aria-label="QR code for the web app address"
    shapeRendering="crispEdges">
    <path d={code.path} fill="currentColor" />
  </svg>;
}

export function WebAppPanel() {
  const api = window.omgui.webAccess;
  const [state, setState] = useState<WebState | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  // Only the reply to the latest switch change may replace what the switch shows.
  const choice = useRef(0);

  const run = useCallback(async (action: () => Promise<WebState | void>) => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const next = await action();
      if (next) setState(next);
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(false);
    }
  }, []);

  // Never disabled while a change runs, so Off can always overtake a slow start.
  const choose = useCallback(async (value: boolean) => {
    if (!api) return;
    const request = ++choice.current;
    setError(null);
    setNotice(null);
    setState(current => current && {...current, desired: value});
    try {
      const next = await api.setEnabled(value);
      if (choice.current === request) setState(next);
    } catch (failure) {
      if (choice.current !== request) return;
      setError(errorMessage(failure));
      await api.state().then(setState, () => {});
    }
  }, [api]);

  useEffect(() => {
    if (!api) return;
    let live = true;
    const load = () => api.state().then(next => { if (live) setState(next); }, failure => { if (live) setError(errorMessage(failure)); });
    void load();
    const stop = api.subscribe(() => { void load(); });
    return () => { live = false; stop(); };
  }, [api]);

  if (!api) return null;
  const url = state?.url ?? null;
  const status = state && statusText[state.status];

  return <VStack as="section" gap={3} className="preferences-group web-app-panel">
    <Heading level={3}>Web app</Heading>
    <Switch label="Serve the app to browsers on my Tailscale network"
      description="Stays on after restarts and updates until you turn it off. Keep this computer awake and Oh My GUI running. Approve each matching code to let that browser control sessions and access project files."
      value={state?.desired ?? false} isDisabled={!state} size="sm" labelPosition="start" labelSpacing="spread" width="100%"
      onChange={checked => void choose(checked)} />
    {status && <Text as="p" role="status" type="supporting">{status}</Text>}
    {state?.error && <p className="preferences-error" role="alert">{state.error}</p>}
    {state?.status === 'waiting' && <HStack gap={2}>
      <Button size="sm" variant="secondary" label="Try now" onClick={() => void choose(true)} />
    </HStack>}
    {!url && <VStack gap={1}>
      <Text as="p" type="label">Before you connect</Text>
      <Text as="p" type="supporting">
        Open Peers and sign in to built-in or system Tailscale. Enable HTTPS certificates in the Tailscale admin console.
      </Text>
    </VStack>}
    {url && <VStack gap={2}>
      <Text as="p" type="label">Private address</Text>
      <HStack gap={3} align="center" wrap="wrap">
        <Qr url={url} />
        <VStack gap={2} className="web-app-url">
          <Text as="p" className="web-app-url">{url}</Text>
          <HStack gap={2}>
            <Button size="sm" variant="secondary" label="Copy address" isDisabled={busy}
              onClick={() => void run(async () => { await api.copy(); setNotice('Address copied.'); })} />
          </HStack>
          <Text as="p" type="supporting">Open this address in a browser on a device signed in to your tailnet, or scan the code.</Text>
        </VStack>
      </HStack>
    </VStack>}
    {state?.url && <VStack gap={1}>
      <Text as="p" type="label">Paired browsers</Text>
      {state.devices.length === 0
        ? <Text as="p" type="supporting">No browsers are paired yet.</Text>
        : state.devices.map(device => <HStack key={device.id} gap={2} align="center" className="web-app-device">
          <StackItem size="fill">
            <VStack gap={0}>
              <Text as="p">{device.label}</Text>
              <Text as="p" type="supporting">Last seen {new Date(device.lastSeen).toLocaleString()}</Text>
            </VStack>
          </StackItem>
          <Button size="sm" variant="secondary" label="Revoke" aria-label={`Revoke ${device.label}`} isDisabled={busy}
            onClick={() => void run(() => api.revoke(device.id))} />
        </HStack>)}
    </VStack>}
    {error && <p className="preferences-error" role="alert">{error}</p>}
    {notice && <Text as="p" role="status" type="supporting">{notice}</Text>}
  </VStack>;
}
