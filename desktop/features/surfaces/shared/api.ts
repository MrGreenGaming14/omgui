import {isRasterLink} from '../../images/shared/api';

export const SURFACE_DOCUMENT_EXTENSIONS = ['pdf', 'xlsx', 'xlsm', 'docx', 'pptx', 'png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp'] as const;
export const SURFACE_HTML_EXTENSIONS = ['html', 'htm', 'xhtml'] as const;

export type SurfaceMode = 'pixel' | 'document';
export type BrowserCapture = 'screencast' | 'virtualDisplay';

export interface SurfaceEntry {
  uri: string;
  name: string;
  server: string;
  mode: SurfaceMode;
  width: number;
  height: number;
  shared: boolean;
  version: number;
  problem: string | null;
}

export interface SurfaceOffer {
  uri: string;
  name: string;
  server: string;
  mode: SurfaceMode;
  width: number;
  height: number;
}

export interface SurfacesSnapshot {
  revision: string;
  browser: {label: string; sandbox: boolean} | null;
  capture: BrowserCapture;
  virtualDisplayUnavailable: string | null;
  capturePending: boolean;
  open: SurfaceEntry[];
  available: SurfaceOffer[];
}

export interface SurfaceFrame {
  generation: number;
  width: number;
  height: number;
  mime: 'image/png' | 'image/jpeg' | '';
  data: Uint8Array | null;
  problem: string | null;
}

export interface SurfaceLink {
  x: number;
  y: number;
  width: number;
  height: number;
  page: number | null;
  url: string | null;
}

export interface SurfacePage {
  width: number;
  height: number;
  links: SurfaceLink[];
}

export interface SurfaceDocument {
  version: number;
  format: string;
  pages: SurfacePage[];
}

export interface SurfacePreview {
  data: Uint8Array;
  width: number;
  height: number;
  pages: number;
  uri: string | null;
}

export type SurfacePreviewTarget = {kind: 'file' | 'surface' | 'url'; value: string};

export interface SurfaceModifiers {
  shift: boolean;
  ctrl: boolean;
  alt: boolean;
  meta: boolean;
}

export type SurfaceButton = 'left' | 'middle' | 'right' | 'back' | 'forward';

export type SurfaceInput =
  | {kind: 'mouseMove'; x: number; y: number}
  | {kind: 'mouseButton'; x: number; y: number; button: SurfaceButton; pressed: boolean; modifiers: SurfaceModifiers}
  | {kind: 'scroll'; x: number; y: number; dx: number; dy: number; modifiers: SurfaceModifiers}
  | {kind: 'key'; key: string; code: string; pressed: boolean; modifiers: SurfaceModifiers}
  | {kind: 'text'; text: string}
  | {kind: 'resize'; width: number; height: number};

export interface SurfacesApi {
  surfacesSnapshot(sessionId: string | null, revision: string | null, waitMs: number): Promise<SurfacesSnapshot | null>;
  surfacesOpenUrl(sessionId: string | null, url: string): Promise<SurfaceEntry>;
  surfacesOpenFile(sessionId: string | null): Promise<SurfaceEntry | null>;
  surfacesPreview(sessionId: string, target: SurfacePreviewTarget): Promise<SurfacePreview | null>;
  surfacesOpenSessionFile(sessionId: string, path: string): Promise<SurfaceEntry>;
  surfacesConnect(sessionId: string | null, address: string, password: string): Promise<SurfaceEntry>;
  surfacesOpenAvailable(sessionId: string | null, uri: string): Promise<SurfaceEntry>;
  surfacesClose(sessionId: string | null, uri: string): Promise<void>;
  surfacesSetCapture(capture: BrowserCapture): Promise<void>;
  surfacesFrame(sessionId: string | null, uri: string, generation: number | null, waitMs: number): Promise<SurfaceFrame | null>;
  surfacesRelease(sessionId: string | null, uri: string): Promise<void>;
  surfacesInput(sessionId: string | null, uri: string, input: SurfaceInput): Promise<void>;
  surfacesDocument(sessionId: string | null, uri: string): Promise<SurfaceDocument>;
  surfacesPage(sessionId: string | null, uri: string, version: number, page: number, scale: number): Promise<Uint8Array>;
  surfacesOpenLink(sessionId: string | null, uri: string, version: number, page: number, link: number): Promise<void>;
}

const formats = new Set<string>([...SURFACE_DOCUMENT_EXTENSIONS, ...SURFACE_HTML_EXTENSIONS]);
const ephemeralSurface = /^surface:\/\/(?:browser\/tab\d+|docs\/\d+)$/u;

export function surfaceTarget(href: string): SurfacePreviewTarget | undefined {
  if (/^surface:\/\/[^/]+\/.+/u.test(href)) {
    return ephemeralSurface.test(href) ? undefined : {kind: 'surface', value: href};
  }
  if (/^https?:\/\//i.test(href)) {
    try {
      const url = new URL(href);
      if (!url.username && !url.password) return {kind: 'url', value: url.href};
    } catch {  }
    return;
  }
  if (/^(?:\/\/|[a-z]+:\/\/)|[?#]|%2f|%5c/i.test(href)) return;
  try {
    const value = decodeURIComponent(href);
    const extension = value.slice(value.lastIndexOf('.') + 1).toLowerCase();
    if (value.includes('.') && formats.has(extension) && !isRasterLink(href)) return {kind: 'file', value};
  } catch {  }
}

export const surfaceTiles = {
  surfaces: {title: 'Surfaces', icon: 'viewColumns', lifecycle: 'own'},
} as const;

export const surfaceGestures = {
  surfaces: [
    'surfacesOpenUrl', 'surfacesOpenFile', 'surfacesOpenSessionFile', 'surfacesConnect', 'surfacesOpenAvailable',
    'surfacesClose', 'surfacesSetCapture', 'surfacesOpenLink',
  ],
  chat: ['surfacesOpenSessionFile'],
} as const;

export function imageSurfaceTarget(src: string) {
  const target = surfaceTarget(src);
  return target?.kind === 'url' ? undefined : target;
}

export function previewableReference(url: string, fallback: (url: string) => boolean): boolean {
  const target = surfaceTarget(url);
  return target ? target.kind !== 'url' : fallback(url);
}
