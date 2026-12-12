import {isAbsolute, relative, sep} from 'node:path';
import {fileURLToPath} from 'node:url';

function isRendererAsset(rawURL: string, rendererDir: string): boolean {
  try {
    const url = new URL(rawURL);
    if (url.protocol !== "file:" || url.hostname) return false;
    const path = relative(rendererDir, fileURLToPath(url));
    return path !== "" && path !== ".." && !path.startsWith(`..${sep}`) && !isAbsolute(path);
  } catch {
    return false;
  }
}

type AssetRequest = Pick<Electron.OnBeforeRequestListenerDetails, 'url' | 'resourceType' | 'webContentsId'>;

export function allowRendererRequest({url, resourceType, webContentsId}: AssetRequest,
  mainId: number | undefined, expectedURL: string, rendererDir: string, devHost?: string) {
  const main = webContentsId !== undefined && webContentsId === mainId;
  if (resourceType === 'mainFrame') return url === expectedURL && (webContentsId === undefined || main);
  if (resourceType === 'subFrame') return false;
  if (!main && resourceType !== 'stylesheet' && resourceType !== 'font') {
    // Chromium fetches dedicated workers without an owning WebContents.
    // Allow only the bundled entry (or its two source modules in Vite).
    if (webContentsId !== undefined || (resourceType !== 'script' && resourceType !== 'other')) return false;
    return devHost
      ? url === `http://${devHost}/composerGlow.worker.ts` || url === `http://${devHost}/glowPainter.ts`
      : url === new URL('composerGlow.worker.js', expectedURL).href;
  }
  return devHost
    ? url.startsWith(`http://${devHost}/`) || (resourceType === 'webSocket' && url.startsWith(`ws://${devHost}/`))
    : isRendererAsset(url, rendererDir);
}
