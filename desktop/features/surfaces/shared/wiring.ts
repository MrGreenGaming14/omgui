import {parseSessionId} from '../../../app/shared/sessionId';
import {plainText, int} from '../../../app/shared/validation';
import {requestsFor} from '../../../app/shared/request';
import type {SurfacesApi, SurfacePreviewTarget, BrowserCapture, SurfaceInput} from './api';
import {
  parseSurfaceUri, parseSurfaceUrl, parseSurfacePreviewTarget, parseSurfaceSessionPath, parseCapture,
  parseSurfaceInput, MAX_PAGES, finite, MAX_LINKS,
} from './surfaces';

const MAX_SURFACES_WAIT_MS = 30_000;
const MAX_ADDRESS = 255;
const MAX_PASSWORD = 1_024;
const MIN_PAGE_SCALE = 0.05;
const MAX_PAGE_SCALE = 8;

function parseSurfaceSession(value: unknown): string | null {
  return value === null ? null : parseSessionId(value);
}

function parseSurfaceAddress(value: unknown): string {
  const address = plainText(value, MAX_ADDRESS, 'VNC address').trim();
  if (!address || /\s/u.test(address)) throw new TypeError('Enter the VNC server as host:port');
  return address;
}

function parsePassword(value: unknown): string {
  if (typeof value !== 'string' || value.length > MAX_PASSWORD || value.includes('\0')) {
    throw new TypeError('Invalid VNC password');
  }
  return value;
}

function parseWait(value: unknown): number {
  return int(value, 0, MAX_SURFACES_WAIT_MS, 'wait');
}

function parseRevision(value: unknown): string | null {
  if (value === null) return null;
  if (typeof value !== 'string' || !/^[0-9]{1,32}$/u.test(value)) throw new TypeError('Invalid surfaces revision');
  return value;
}

const surface = 'Opening or closing a surface requires a user gesture.';
const surfaceRequest = requestsFor<SurfacesApi>({
  gesture: {
    surfacesOpenUrl: surface,
    surfacesOpenFile: surface,
    surfacesOpenSessionFile: surface,
    surfacesConnect: surface,
    surfacesOpenAvailable: surface,
    surfacesClose: surface,
    surfacesSetCapture: surface,
    surfacesOpenLink: surface,
  },
});

function surfaceArgs([session, uri]: readonly unknown[]): [string | null, string] {
  return [parseSurfaceSession(session), parseSurfaceUri(uri)];
}

export const surfacesRequests = {
  surfacesSnapshot: surfaceRequest('surfacesSnapshot', 3, ([session, revision, wait]): [string | null, string | null, number] =>
    [parseSurfaceSession(session), parseRevision(revision), parseWait(wait)]),
  surfacesOpenUrl: surfaceRequest('surfacesOpenUrl', 2, ([session, url]): [string | null, string] =>
    [parseSurfaceSession(session), parseSurfaceUrl(url)]),
  surfacesOpenFile: surfaceRequest('surfacesOpenFile', 1, ([session]): [string | null] => [parseSurfaceSession(session)]),
  surfacesPreview: surfaceRequest('surfacesPreview', 2, ([session, target]): [string, SurfacePreviewTarget] =>
    [parseSessionId(session), parseSurfacePreviewTarget(target)]),
  surfacesOpenSessionFile: surfaceRequest('surfacesOpenSessionFile', 2, ([session, path]): [string, string] =>
    [parseSessionId(session), parseSurfaceSessionPath(path)]),
  surfacesConnect: surfaceRequest('surfacesConnect', 3, ([session, address, password]): [string | null, string, string] =>
    [parseSurfaceSession(session), parseSurfaceAddress(address), parsePassword(password)]),
  surfacesOpenAvailable: surfaceRequest('surfacesOpenAvailable', 2, surfaceArgs),
  surfacesClose: surfaceRequest('surfacesClose', 2, surfaceArgs),
  surfacesSetCapture: surfaceRequest('surfacesSetCapture', 1, ([capture]): [BrowserCapture] => [parseCapture(capture)]),
  surfacesFrame: surfaceRequest('surfacesFrame', 4, ([session, uri, generation, wait]): [string | null, string, number | null, number] =>
    [parseSurfaceSession(session), parseSurfaceUri(uri),
      generation === null ? null : int(generation, 0, Number.MAX_SAFE_INTEGER, 'frame generation'), parseWait(wait)]),
  surfacesRelease: surfaceRequest('surfacesRelease', 2, surfaceArgs),
  surfacesInput: surfaceRequest('surfacesInput', 3, ([session, uri, input]): [string | null, string, SurfaceInput] =>
    [parseSurfaceSession(session), parseSurfaceUri(uri), parseSurfaceInput(input)]),
  surfacesDocument: surfaceRequest('surfacesDocument', 2, surfaceArgs),
  surfacesPage: surfaceRequest('surfacesPage', 5, ([session, uri, version, page, scale]): [string | null, string, number, number, number] =>
    [parseSurfaceSession(session), parseSurfaceUri(uri), int(version, 0, 0xFFFF_FFFF, 'document version'),
      int(page, 0, MAX_PAGES - 1, 'page'), finite(scale, MIN_PAGE_SCALE, MAX_PAGE_SCALE, 'page scale')]),
  surfacesOpenLink: surfaceRequest('surfacesOpenLink', 5, ([session, uri, version, page, link]): [string | null, string, number, number, number] =>
    [parseSurfaceSession(session), parseSurfaceUri(uri), int(version, 0, 0xFFFF_FFFF, 'document version'),
      int(page, 0, MAX_PAGES - 1, 'page'), int(link, 0, MAX_LINKS - 1, 'link')]),
};
