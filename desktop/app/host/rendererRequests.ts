import {isAbsolute, relative, sep} from 'node:path';
import {fileURLToPath} from 'node:url';

interface DetachedDocumentPolicy {
  url: string;
  allowsResource: (resourceType: string) => boolean;
}

type RendererContentRole = 'main' | 'detached';

interface RendererContentRegistry {
  classify(webContentsId: number, role: RendererContentRole): void;
  release(webContentsId: number): void;
  role(webContentsId: number | undefined): RendererContentRole | undefined;
}

export function createRendererContentRegistry(): RendererContentRegistry {
  const roles = new Map<number, RendererContentRole>();
  return {
    classify(webContentsId, role) {
      if (!Number.isSafeInteger(webContentsId) || webContentsId <= 0) throw new TypeError('Invalid web contents ID');
      roles.set(webContentsId, role);
    },
    release(webContentsId) {
      roles.delete(webContentsId);
    },
    role(webContentsId) {
      return webContentsId === undefined ? undefined : roles.get(webContentsId);
    },
  };
}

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

function isDevAsset(rawURL: string, devHost: string, protocol: 'http:' | 'ws:'): boolean {
  try {
    const url = new URL(rawURL);
    return url.protocol === protocol && url.host === devHost && !url.username && !url.password;
  } catch {
    return false;
  }
}

function isOwnerlessWorker(rawURL: string, resourceType: string, expectedURL: string, devHost?: string): boolean {
  if (resourceType !== 'script' && resourceType !== 'other') return false;
  if (rawURL === new URL('tile-host.worker.js', expectedURL).href) return true;
  if (!devHost) return rawURL === new URL('composerGlow.worker.js', expectedURL).href;
  const composer = `http://${devHost}/features/composer/renderer`;
  return rawURL === `${composer}/composerGlow.worker.ts` || rawURL === `${composer}/glowPainter.ts`;
}

const MAIN_ASSET_TYPES: Readonly<Record<string, true>> = {
  stylesheet: true, script: true, font: true, image: true, media: true, other: true,
};
const MAIN_DEV_TYPES: Readonly<Record<string, true>> = {...MAIN_ASSET_TYPES, xhr: true};

function allowMainRequest(url: string, resourceType: string, expectedURL: string, rendererDir: string, devHost?: string): boolean {
  if (resourceType === 'mainFrame') return url === expectedURL;
  if (resourceType === 'subFrame') return false;
  if (devHost) {
    if (resourceType === 'webSocket') return isDevAsset(url, devHost, 'ws:');
    if ((resourceType === 'image' || resourceType === 'font') && url.startsWith('data:')) return true;
    return Object.hasOwn(MAIN_DEV_TYPES, resourceType) && isDevAsset(url, devHost, 'http:');
  }
  if ((resourceType === 'image' || resourceType === 'font') && url.startsWith('data:')) return true;
  return Object.hasOwn(MAIN_ASSET_TYPES, resourceType) && isRendererAsset(url, rendererDir);
}

function allowDetachedRequest(url: string, resourceType: string, rendererDir: string, policy: DetachedDocumentPolicy, devHost?: string): boolean {
  if (resourceType === 'mainFrame') return url === policy.url;
  if (!policy.allowsResource(resourceType)) return false;
  if (url.startsWith('data:')) return resourceType === 'image' || resourceType === 'font';
  return devHost ? isDevAsset(url, devHost, 'http:') : isRendererAsset(url, rendererDir);
}

type AssetRequest = Pick<Electron.OnBeforeRequestListenerDetails, 'url' | 'resourceType' | 'webContentsId'>;

export function allowRendererRequest({url, resourceType, webContentsId}: AssetRequest,
  role: RendererContentRole | undefined, expectedURL: string, rendererDir: string, detached: DetachedDocumentPolicy, devHost?: string) {
  if (role === 'main') return allowMainRequest(url, resourceType, expectedURL, rendererDir, devHost);
  if (role === 'detached') return allowDetachedRequest(url, resourceType, rendererDir, detached, devHost);
  if (webContentsId !== undefined) return false;
  if (resourceType === 'mainFrame') return url === expectedURL;
  return isOwnerlessWorker(url, resourceType, expectedURL, devHost);
}
