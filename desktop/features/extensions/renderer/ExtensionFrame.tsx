import {useEffect, useRef, useSyncExternalStore} from 'react';
import {hostClient, rendererClient} from '../../../ui/client';
import {
  extensionRegistry, frameActionOwner, frameURL, type ExtensionRegistry, type ExtensionSettingsApi, type RpcResponse,
} from '../shared/api';

const tokens = ['--color-text-primary', '--color-text-secondary', '--color-background-body', '--color-background-card',
  '--color-border', '--color-accent', '--color-accent-muted', '--spacing-1', '--spacing-2', '--spacing-3', '--radius-md'];

function sendTheme(frame: HTMLIFrameElement) {
  const style = getComputedStyle(frame);
  frame.contentWindow?.postMessage({type: 'omgui:theme', tokens: Object.fromEntries(tokens.map(name => [name, style.getPropertyValue(name)]))}, '*');
}

// Bind the action to the mounted tile, not a frame-supplied owner or gesture.
export async function dispatchFrameMessage(event: MessageEvent, source: Window | null, tile: string,
  registry: ExtensionRegistry, client: Pick<ExtensionSettingsApi, 'extensionFrameAction'>): Promise<RpcResponse | undefined> {
  if (!source || event.source !== source || event.origin !== 'null') return;
  const request = event.data;
  if (request?.jsonrpc !== '2.0' || request.method !== 'ui/action' || !Number.isSafeInteger(request.id) || request.id < 0) return;
  const {id, params} = request;
  try {
    if (params?.tile !== tile || typeof params.action !== 'string' || 'gesture' in params || !Object.hasOwn(params, 'payload')) {
      throw new Error('Invalid frame action');
    }
    frameActionOwner(tile, params.action, registry);
    const payload = JSON.stringify(params.payload);
    if (payload === undefined || payload.length > 65536) throw new Error('Invalid frame payload');
    const result = await client.extensionFrameAction(tile, params.action, payload);
    return {jsonrpc: '2.0', id, result};
  } catch (error) {
    return {jsonrpc: '2.0', id, error: {code: -32000, message: error instanceof Error ? error.message : 'Frame action failed'}};
  }
}

export function ExtensionFrame({tile, registry = extensionRegistry}: {tile: string; registry?: ExtensionRegistry}) {
  const ref = useRef<HTMLIFrameElement>(null);
  useSyncExternalStore(registry.subscribe, registry.snapshot, registry.snapshot);
  const item = registry.tile(tile);
  const manifest = item && registry.get(item.owner);
  const url = manifest && registry.isEnabled(manifest.id) && frameURL(manifest, tile);
  useEffect(() => {
    const frame = ref.current;
    if (!frame || !url) return;
    const observer = new MutationObserver(() => sendTheme(frame));
    observer.observe(document.documentElement, {attributes: true});
    const receive = async (event: MessageEvent) => {
      const reply = await dispatchFrameMessage(event, frame.contentWindow, tile, registry, rendererClient<ExtensionSettingsApi>());
      if (reply && ref.current === frame) frame.contentWindow?.postMessage(reply, '*');
    };
    window.addEventListener('message', receive);
    return () => {
      window.removeEventListener('message', receive);
      observer.disconnect();
    };
  }, [registry, tile, url]);
  if (!url || !item || hostClient().host !== 'desktop') return null;
  return <iframe ref={ref} title={item.tile.title} sandbox="allow-scripts" referrerPolicy="no-referrer"
    width="100%" height="100%" src={url} onLoad={event => sendTheme(event.currentTarget)} />;
}
