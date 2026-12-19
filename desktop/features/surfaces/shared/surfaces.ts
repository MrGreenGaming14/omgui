import {plainText, isPlainRecord, int} from '../../../app/shared/validation';
import type {
  SurfacePreviewTarget, BrowserCapture, SurfaceModifiers, SurfaceButton, SurfaceInput, SurfacePreview,
  SurfaceMode, SurfaceOffer, SurfaceEntry, SurfacesSnapshot, SurfaceFrame, SurfaceLink, SurfaceDocument,
} from './api';
import {hasPngSignature} from '../../../app/shared/attachments';

export const SURFACES_WAIT_MS = 25_000;
export const SURFACE_FRAME_WAIT_MS = 10_000;
const MAX_URI = 512;
const MAX_URL = 8_192;
const MAX_PATH = 4_096;
const SURFACE_PREVIEW_MAX_EDGE = 640;
const MAX_PREVIEW_BYTES = 2 * 1024 * 1024;
const MAX_KEY = 64;
const MAX_TEXT = 4_096;
const MAX_TEXT_FIELD = 4_096;
const MAX_EDGE = 8_192;
const MAX_SCROLL = 100_000;
export const MAX_PAGES = 100_000;
export const MAX_LINKS = 512;
const MAX_SURFACES = 512;
const MAX_REVISION = 32;

function nullableText(value: unknown, max: number, label: string): string | null {
  return value === null || value === undefined ? null : plainText(value, max, label);
}

export function finite(value: unknown, min: number, max: number, label: string): number {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < min || value > max) {
    throw new TypeError(`Invalid ${label}`);
  }
  return value;
}

export function parseSurfaceUri(value: unknown): string {
  const uri = plainText(value, MAX_URI, 'surface');
  if (!/^surface:\/\/[^/]+\/.+$/u.test(uri)) throw new TypeError('Invalid surface');
  return uri;
}

export function parseSurfaceUrl(value: unknown): string {
  const url = plainText(value, MAX_URL, 'page address').trim();
  if (!url) throw new TypeError('Enter a page address');
  const scheme = /^([a-z][a-z0-9+.-]*):\/\//iu.exec(url)?.[1]?.toLowerCase();
  if ((scheme && scheme !== 'http' && scheme !== 'https') || /^(about|data|file|chrome|javascript|mailto):/iu.test(url)) {
    throw new TypeError('Only http and https pages open in a browser surface');
  }
  return url;
}

export function parseSurfaceSessionPath(value: unknown): string {
  const path = plainText(value, MAX_PATH, 'file path');
  if (!path || path.trim() !== path) throw new TypeError('Invalid file path');
  if (/^[a-z][a-z0-9+.-]+:\/\//iu.test(path) || /^(file|data|javascript|about|chrome|mailto):/iu.test(path) ||
      path.startsWith('//') || path.startsWith('\\\\') || /[/\\]$/u.test(path)) {
    throw new TypeError('Invalid file path');
  }
  const body = /^[/\\]/u.test(path) ? path.slice(1) : path;
  for (const segment of body.split(/[/\\]/u)) {
    if (!segment || segment === '..') throw new TypeError('Invalid file path');
  }
  return path;
}

export function parseSurfacePreviewTarget(value: unknown): SurfacePreviewTarget {
  if (!isPlainRecord(value)) throw new TypeError('Invalid preview target');
  const keys = Reflect.ownKeys(value);
  if (keys.length !== 2 || !Object.hasOwn(value, 'kind') || !Object.hasOwn(value, 'value')) {
    throw new TypeError('Invalid preview target');
  }
  switch (value.kind) {
    case 'file': return {kind: 'file', value: parseSurfaceSessionPath(value.value)};
    case 'surface': return {kind: 'surface', value: parseSurfaceUri(value.value)};
    case 'url': return {kind: 'url', value: parseSurfaceUrl(value.value)};
    default: throw new TypeError('Invalid preview target');
  }
}

export function parseCapture(value: unknown): BrowserCapture {
  if (value === 'screencast' || value === 'virtualDisplay') return value;
  throw new TypeError('Invalid browser capture');
}

function parseModifiers(value: unknown): SurfaceModifiers {
  if (!isPlainRecord(value)) throw new TypeError('Invalid input modifiers');
  const {shift, ctrl, alt, meta, ...rest} = value;
  if (typeof shift !== 'boolean' || typeof ctrl !== 'boolean' || typeof alt !== 'boolean' || typeof meta !== 'boolean' ||
      Object.keys(rest).length) {
    throw new TypeError('Invalid input modifiers');
  }
  return {shift, ctrl, alt, meta};
}

function coordinate(value: unknown): number {
  return finite(value, 0, MAX_EDGE, 'input position');
}

function parseButton(value: unknown): SurfaceButton {
  if (value === 'left' || value === 'middle' || value === 'right' || value === 'back' || value === 'forward') return value;
  throw new TypeError('Invalid mouse button');
}

export function parseSurfaceInput(value: unknown): SurfaceInput {
  if (!isPlainRecord(value)) throw new TypeError('Invalid surface input');
  const fields = Object.keys(value).length;
  const exactly = (count: number) => {
    if (fields !== count) throw new TypeError('Invalid surface input');
  };
  switch (value.kind) {
    case 'mouseMove':
      exactly(3);
      return {kind: 'mouseMove', x: coordinate(value.x), y: coordinate(value.y)};
    case 'mouseButton':
      exactly(6);
      if (typeof value.pressed !== 'boolean') throw new TypeError('Invalid surface input');
      return {kind: 'mouseButton', x: coordinate(value.x), y: coordinate(value.y), button: parseButton(value.button),
        pressed: value.pressed, modifiers: parseModifiers(value.modifiers)};
    case 'scroll':
      exactly(6);
      return {kind: 'scroll', x: coordinate(value.x), y: coordinate(value.y),
        dx: finite(value.dx, -MAX_SCROLL, MAX_SCROLL, 'scroll'), dy: finite(value.dy, -MAX_SCROLL, MAX_SCROLL, 'scroll'),
        modifiers: parseModifiers(value.modifiers)};
    case 'key': {
      exactly(5);
      const key = plainText(value.key, MAX_KEY, 'key');
      if (!key || typeof value.pressed !== 'boolean') throw new TypeError('Invalid surface input');
      return {kind: 'key', key, code: plainText(value.code, MAX_KEY, 'key code'), pressed: value.pressed,
        modifiers: parseModifiers(value.modifiers)};
    }
    case 'text': {
      exactly(2);
      const text = plainText(value.text, MAX_TEXT, 'text input');
      if (!text) throw new TypeError('Invalid text input');
      return {kind: 'text', text};
    }
    case 'resize':
      exactly(3);
      return {kind: 'resize', width: int(value.width, 1, MAX_EDGE, 'surface size'), height: int(value.height, 1, MAX_EDGE, 'surface size')};
    default:
      throw new TypeError('Invalid surface input');
  }
}

function pngEdges(data: Uint8Array): [number, number] | null {
  if (data.length < 24 || data[12] !== 0x49 || data[13] !== 0x48 || data[14] !== 0x44 || data[15] !== 0x52) return null;
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  return [view.getUint32(16), view.getUint32(20)];
}

export function parseSurfacePreview(value: unknown): SurfacePreview | null {
  if (value === null || value === undefined) return null;
  if (!isPlainRecord(value)) throw new TypeError('Invalid surface preview');
  const {data, width, height, pages, uri} = value;
  if (!(data instanceof Uint8Array) || data.byteLength > MAX_PREVIEW_BYTES || !hasPngSignature(data)) {
    throw new TypeError('Invalid surface preview picture');
  }
  const edges = pngEdges(data);
  if (!edges || edges.some(edge => edge < 1 || edge > SURFACE_PREVIEW_MAX_EDGE)) throw new TypeError('Invalid surface preview picture');
  return {
    data,
    width: int(width, 1, 0xFFFF_FFFF, 'preview width'),
    height: int(height, 1, 0xFFFF_FFFF, 'preview height'),
    pages: int(pages, 0, MAX_PAGES, 'preview pages'),
    uri: uri === null || uri === undefined ? null : parseSurfaceUri(uri),
  };
}

function parseMode(value: unknown): SurfaceMode {
  if (value === 'pixel' || value === 'document') return value;
  throw new TypeError('Invalid surface mode');
}

function parseOffer(value: unknown): SurfaceOffer {
  if (!isPlainRecord(value)) throw new TypeError('Invalid surface');
  return {
    uri: parseSurfaceUri(value.uri),
    name: plainText(value.name, MAX_TEXT_FIELD, 'surface name'),
    server: plainText(value.server, MAX_TEXT_FIELD, 'surface server'),
    mode: parseMode(value.mode),
    width: int(value.width, 0, 0xFFFF_FFFF, 'surface width'),
    height: int(value.height, 0, 0xFFFF_FFFF, 'surface height'),
  };
}

function parseEntryValue(value: unknown): SurfaceEntry {
  const offer = parseOffer(value);
  const record = value as Record<string, unknown>;
  if (typeof record.shared !== 'boolean') throw new TypeError('Invalid surface');
  return {
    ...offer,
    shared: record.shared,
    version: int(record.version, 0, 0xFFFF_FFFF, 'document version'),
    problem: nullableText(record.problem, MAX_TEXT_FIELD, 'surface problem'),
  };
}

export function parseSurfaceEntry(json: string): SurfaceEntry {
  return parseEntryValue(JSON.parse(json));
}

export function parseSurfacesSnapshot(json: string | null | undefined): SurfacesSnapshot | null {
  if (json === null || json === undefined) return null;
  const value: unknown = JSON.parse(json);
  if (!isPlainRecord(value)) throw new TypeError('Invalid surfaces snapshot');
  const {revision, browser, capture, virtualDisplayUnavailable, capturePending, open, available} = value;
  if (typeof revision !== 'string' || revision.length > MAX_REVISION || !/^[0-9]+$/u.test(revision) ||
      typeof capturePending !== 'boolean' || !Array.isArray(open) || !Array.isArray(available) ||
      open.length > MAX_SURFACES || available.length > MAX_SURFACES) {
    throw new TypeError('Invalid surfaces snapshot');
  }
  let parsedBrowser: SurfacesSnapshot['browser'] = null;
  if (browser !== null) {
    if (!isPlainRecord(browser) || typeof browser.sandbox !== 'boolean') throw new TypeError('Invalid browser');
    parsedBrowser = {label: plainText(browser.label, MAX_TEXT_FIELD, 'browser'), sandbox: browser.sandbox};
  }
  return {
    revision,
    browser: parsedBrowser,
    capture: parseCapture(capture),
    virtualDisplayUnavailable: nullableText(virtualDisplayUnavailable, MAX_TEXT_FIELD, 'virtual display'),
    capturePending,
    open: open.map(parseEntryValue),
    available: available.map(parseOffer),
  };
}

export function parseSurfaceFrame(value: unknown): SurfaceFrame | null {
  if (value === null || value === undefined) return null;
  if (!isPlainRecord(value)) throw new TypeError('Invalid surface frame');
  const {generation, width, height, mime, data, problem} = value;
  if (mime !== 'image/png' && mime !== 'image/jpeg' && mime !== '') throw new TypeError('Invalid surface frame');
  if (data !== null && data !== undefined && !(data instanceof Uint8Array)) throw new TypeError('Invalid surface frame');
  const picture = data instanceof Uint8Array ? data : null;
  if ((picture === null) !== (mime === '')) throw new TypeError('Invalid surface frame');
  return {
    generation: int(generation, 0, Number.MAX_SAFE_INTEGER, 'frame generation'),
    width: int(width, 0, MAX_EDGE, 'frame width'),
    height: int(height, 0, MAX_EDGE, 'frame height'),
    mime,
    data: picture,
    problem: nullableText(problem, MAX_TEXT_FIELD, 'surface problem'),
  };
}

function parseLink(value: unknown): SurfaceLink {
  if (!isPlainRecord(value)) throw new TypeError('Invalid document link');
  return {
    x: finite(value.x, -1e7, 1e7, 'document link'),
    y: finite(value.y, -1e7, 1e7, 'document link'),
    width: finite(value.width, 0, 1e7, 'document link'),
    height: finite(value.height, 0, 1e7, 'document link'),
    page: value.page === null || value.page === undefined ? null : int(value.page, 0, MAX_PAGES - 1, 'document link'),
    url: nullableText(value.url, MAX_URL, 'document link'),
  };
}

export function parseSurfaceDocument(json: string): SurfaceDocument {
  const value: unknown = JSON.parse(json);
  if (!isPlainRecord(value) || !Array.isArray(value.pages) || value.pages.length > MAX_PAGES) {
    throw new TypeError('Invalid document');
  }
  return {
    version: int(value.version, 0, 0xFFFF_FFFF, 'document version'),
    format: plainText(value.format, 16, 'document format'),
    pages: value.pages.map(page => {
      if (!isPlainRecord(page) || !Array.isArray(page.links) || page.links.length > MAX_LINKS) {
        throw new TypeError('Invalid document page');
      }
      return {
        width: finite(page.width, 0, 1e7, 'page size'),
        height: finite(page.height, 0, 1e7, 'page size'),
        links: page.links.map(parseLink),
      };
    }),
  };
}
