import {randomBytes} from 'node:crypto';
import type {Protocol} from 'electron';
import {extensionRegistry, frameURL, type ExtensionRegistry} from '../shared/api';
import type {ExtensionSettingsNative} from './grants';

export function frameEntry(url: string, registry: ExtensionRegistry = extensionRegistry) {
  if (!url.startsWith('omgui-frame://')) return;
  const id = url.slice('omgui-frame://'.length).split('/', 1)[0];
  if (!id || !registry.isEnabled(id)) return;
  const manifest = registry.get(id);
  if (!manifest) return;
  for (const tile of manifest.contributes.tiles ?? []) {
    if (url === frameURL(manifest, tile.id)) return {id, entry: tile.view.entry};
  }
}

// Entry files are self-contained JS, not arbitrary HTML. Only these two scripts
// can run, and the extension receives no Electron preload or same-origin access.
export function frameResponse(script: string, parent: string) {
  const nonce = randomBytes(24).toString('base64');
  const ancestor = parent.startsWith('file:') ? 'file:' : new URL(parent).origin;
  const policy = `default-src 'none'; script-src 'nonce-${nonce}'; style-src 'nonce-${nonce}'; connect-src 'none'; base-uri 'none'; form-action 'none'; frame-src 'none'; frame-ancestors ${ancestor}; sandbox allow-scripts`;
  const html = `<!doctype html><meta charset="utf-8"><style nonce="${nonce}">body{margin:0;color:var(--color-text-primary);background:var(--color-background-body)}</style><body>
<script nonce="${nonce}">
addEventListener('message', event => {
  if (event.source !== parent || event.data?.type !== 'omgui:theme') return;
  for (const [name, value] of Object.entries(event.data.tokens)) document.documentElement.style.setProperty(name, value);
});
</script><script nonce="${nonce}">${script.replace(/<\/script/gi, '<\\/script')}</script>`;
  return new Response(html, {headers: {
    'Content-Type': 'text/html; charset=utf-8', 'Content-Security-Policy': policy,
    'X-Content-Type-Options': 'nosniff', 'Cache-Control': 'no-store', 'Referrer-Policy': 'no-referrer',
  }});
}

export function registerFrameProtocol(protocol: Protocol, native: ExtensionSettingsNative, root: string, parent: () => string) {
  protocol.handle('omgui-frame', async ({url, method}) => {
    const source = frameEntry(url);
    if (!source || method !== 'GET') return new Response(null, {status: 403});
    const script = await native.extensionFrameSource(root, source.id, source.entry);
    if (!frameEntry(url)) return new Response(null, {status: 403});
    return frameResponse(script, parent());
  });
}
