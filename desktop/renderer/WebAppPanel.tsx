import {useCallback, useEffect, useMemo, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Switch} from '@astryxdesign/core/Switch';
import {Heading, Text} from '@astryxdesign/core/Text';
import type {WebState} from '../shared/webAccess';
import {qrPath} from './webQr';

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

  useEffect(() => {
    if (!api) return;
    let live = true;
    const load = () => api.state().then(next => { if (live) setState(next); }, failure => { if (live) setError(errorMessage(failure)); });
    void load();
    const stop = api.subscribe(() => { void load(); });
    return () => { live = false; stop(); };
  }, [api]);

  if (!api) return null;
  const enabled = state?.url != null;

  return <VStack as="section" gap={3} className="preferences-group web-app-panel">
    <Heading level={3}>Web app</Heading>
    <Switch label="Serve the app to browsers on my Tailscale network"
      description="Keep this computer awake and Oh My GUI running. Approve each matching code to let that browser control sessions and access project files."
      value={enabled} isDisabled={busy || !state} size="sm" labelPosition="start" labelSpacing="spread" width="100%"
      onChange={checked => void run(() => api.setEnabled(checked))} />
    {!enabled && <VStack gap={1}>
      <Text as="p" type="label">Before you connect</Text>
      <Text as="p" type="supporting">
        Open Peers and sign in to built-in or system Tailscale. Enable HTTPS certificates in the Tailscale admin console.
      </Text>
    </VStack>}
    {state?.url && <VStack gap={2}>
      <Text as="p" type="label">Private address</Text>
      <HStack gap={3} align="center" wrap="wrap">
        <Qr url={state.url} />
        <VStack gap={2} className="web-app-url">
          <Text as="p" className="web-app-url">{state.url}</Text>
          <HStack gap={2}>
            <Button size="sm" variant="secondary" label="Copy address" isDisabled={busy}
              onClick={() => void run(async () => { await api.copy(); setNotice('Address copied.'); })} />
          </HStack>
          <Text as="p" type="supporting">Open this address in a browser on a device signed in to your tailnet, or scan the code.</Text>
        </VStack>
      </HStack>
    </VStack>}
    {enabled && <VStack gap={1}>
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
