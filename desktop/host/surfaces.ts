import type {BrowserWindow} from 'electron';
import {
  parseSurfaceDocument,
  parseSurfaceEntry,
  parseSurfaceFrame,
  parseSurfacesSnapshot,
  surfacesRequests,
} from '../shared/surfaces';
import type {DesktopHandle} from './feature-host';

interface NativeSurfaceFrame {
  generation: number;
  width: number;
  height: number;
  mime: string;
  data?: Buffer | null;
  problem?: string | null;
}

interface SurfaceConfirmation {
  ticket: string;
  title: string;
  detail: string;
}

export interface SurfacesNative {
  surfacesSnapshot(dataDir: string, session: string | null, revision: string | null, waitMs: number): Promise<string | null | undefined>;
  surfacesOpenUrl(dataDir: string, session: string | null, url: string): Promise<string>;
  surfacesOpenFile(dataDir: string, session: string | null, path: string): Promise<string>;
  surfacesConnect(dataDir: string, session: string | null, address: string, password: string | null): Promise<string>;
  surfacesOpenAvailable(dataDir: string, session: string | null, uri: string): Promise<string>;
  surfacesClose(dataDir: string, session: string | null, uri: string): Promise<void>;
  surfacesSetCapture(dataDir: string, capture: string): Promise<void>;
  surfacesFrame(dataDir: string, session: string | null, uri: string, generation: number | null, waitMs: number):
    Promise<NativeSurfaceFrame | null | undefined>;
  surfacesRelease(dataDir: string, session: string | null, uri: string): Promise<void>;
  surfacesInput(dataDir: string, session: string | null, uri: string, input: string): Promise<SurfaceConfirmation | null | undefined>;
  surfacesFinishInput(dataDir: string, ticket: string, allowed: boolean): Promise<void>;
  surfacesDocument(dataDir: string, session: string | null, uri: string): Promise<string>;
  surfacesPage(dataDir: string, session: string | null, uri: string, version: number, page: number, scale: number): Promise<Buffer>;
  surfacesLinkUrl(dataDir: string, session: string | null, uri: string, version: number, page: number, link: number):
    Promise<string | null | undefined>;
}

export interface SurfacesHost {
  /** The host's open dialog for a document or HTML file; null when cancelled. */
  chooseFile(window: BrowserWindow): Promise<string | null>;
  openExternal(url: string): Promise<void>;
  confirmInput(window: BrowserWindow, title: string, detail: string): Promise<boolean>;
}

/** Document links open in the user's browser only for web and mail addresses. */
export function externalLink(url: string): string | null {
  try {
    const parsed = new URL(url);
    return parsed.protocol === 'http:' || parsed.protocol === 'https:' || parsed.protocol === 'mailto:' ? parsed.href : null;
  } catch {
    return null;
  }
}

export function registerSurfaces(handle: DesktopHandle, native: SurfacesNative, dataDir: string, host: SurfacesHost): void {
  handle(surfacesRequests.surfacesSnapshot, async (_window, session, revision, waitMs) =>
    parseSurfacesSnapshot(await native.surfacesSnapshot(dataDir, session, revision, waitMs)));
  handle(surfacesRequests.surfacesOpenUrl, async (_window, session, url) =>
    parseSurfaceEntry(await native.surfacesOpenUrl(dataDir, session, url)));

  let choosing = false;
  handle(surfacesRequests.surfacesOpenFile, async (window, session) => {
    if (choosing) throw new Error('A file is already being chosen');
    choosing = true;
    try {
      const path = await host.chooseFile(window);
      return path === null ? null : parseSurfaceEntry(await native.surfacesOpenFile(dataDir, session, path));
    } finally {
      choosing = false;
    }
  });

  handle(surfacesRequests.surfacesConnect, async (_window, session, address, password) =>
    parseSurfaceEntry(await native.surfacesConnect(dataDir, session, address, password || null)));
  handle(surfacesRequests.surfacesOpenAvailable, async (_window, session, uri) =>
    parseSurfaceEntry(await native.surfacesOpenAvailable(dataDir, session, uri)));
  handle(surfacesRequests.surfacesClose, (_window, session, uri) => native.surfacesClose(dataDir, session, uri));
  handle(surfacesRequests.surfacesSetCapture, (_window, capture) => native.surfacesSetCapture(dataDir, capture));
  handle(surfacesRequests.surfacesFrame, async (_window, session, uri, generation, waitMs) => {
    const frame = await native.surfacesFrame(dataDir, session, uri, generation, waitMs);
    if (!frame) return null;
    const data = frame.data ? new Uint8Array(frame.data.buffer, frame.data.byteOffset, frame.data.byteLength) : null;
    return parseSurfaceFrame({...frame, data, problem: frame.problem ?? null});
  });
  handle(surfacesRequests.surfacesRelease, (_window, session, uri) => native.surfacesRelease(dataDir, session, uri));
  handle(surfacesRequests.surfacesInput, async (window, session, uri, input) => {
    const pending = await native.surfacesInput(dataDir, session, uri, JSON.stringify(input));
    if (!pending) return;
    let allowed = false;
    try {
      allowed = await host.confirmInput(window, pending.title, pending.detail);
    } finally {
      await native.surfacesFinishInput(dataDir, pending.ticket, allowed);
    }
  });
  handle(surfacesRequests.surfacesDocument, async (_window, session, uri) =>
    parseSurfaceDocument(await native.surfacesDocument(dataDir, session, uri)));
  handle(surfacesRequests.surfacesPage, async (_window, session, uri, version, page, scale) => {
    const png = await native.surfacesPage(dataDir, session, uri, version, page, scale);
    return new Uint8Array(png.buffer, png.byteOffset, png.byteLength);
  });
  handle(surfacesRequests.surfacesOpenLink, async (_window, session, uri, version, page, link) => {
    const url = await native.surfacesLinkUrl(dataDir, session, uri, version, page, link);
    const target = url ? externalLink(url) : null;
    if (!target) throw new Error('This link does not lead to a web page');
    await host.openExternal(target);
  });
}
