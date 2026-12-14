import {parseMarkdownAst, type MarkdownAstNode} from '@astryxdesign/core/Markdown/parser';
import type {Transcript} from '../shared/api';
import type {SurfacePreviewTarget} from '../shared/surfaces';
import {fitsUtf8, isRecord} from '../shared/validation';
import {surfaceTarget} from './surfaceTarget';

export interface SurfaceReferenceItem {
  readonly target: SurfacePreviewTarget;
  readonly label: string;
}

type SurfaceToolName =
  | 'open_browser'
  | 'navigate'
  | 'open_file'
  | 'screenshot'
  | 'click'
  | 'type'
  | 'scroll'
  | 'page_text'
  | 'elements'
  | 'document_data';

const SURFACE_TOOL_RE = /(?:^|[^A-Za-z0-9])surface_(open_browser|navigate|open_file|screenshot|click|type|scroll|page_text|elements|document_data)(?![A-Za-z0-9_])/;
const SURFACE_URI_RE = /^surface:\/\/([^/]+)\/(.+)$/u;
const INPUT_MARKER = '\n\nInput:\n';
const RESULT_MARKER = '\n\nResult:\n';
const MAX_SECTION_BYTES = 16 * 1024;
const MAX_LABEL_CHARS = 80;
const MAX_TURN_REFERENCES = 6;

function cleanLabel(raw: string): string {
  const cleaned = raw.replace(/[\p{Cc}\p{Cf}\p{Cs}\p{Zl}\p{Zp}]/gu, '').trim();
  const chars = [...cleaned];
  if (chars.length <= MAX_LABEL_CHARS) return cleaned;
  return `${chars.slice(0, MAX_LABEL_CHARS - 1).join('').trimEnd()}…`;
}

/** The scheme the host's `normalize_url` adds before opening a scheme-less address. */
function hostNormalized(url: string): string {
  if (!url || url.includes('://') || /^(?:about|data|file|chrome):/.test(url)) return url;
  return url.startsWith('localhost') || url.startsWith('127.') ? `http://${url}` : `https://${url}`;
}

export function canonicalWebUrl(raw: string): string | undefined {
  if (typeof raw !== 'string') return undefined;
  const trimmed = raw.trim();
  if (!trimmed || /[\p{Cc}\uD800-\uDFFF]/u.test(trimmed)) return undefined;
  try {
    const url = new URL(hostNormalized(trimmed));
    if ((url.protocol !== 'http:' && url.protocol !== 'https:') || url.username || url.password) return undefined;
    url.hash = '';
    return url.href;
  } catch {
    return undefined;
  }
}

function parseJsonSection(raw: string | undefined): Record<string, unknown> | undefined {
  if (!raw || !fitsUtf8(raw, MAX_SECTION_BYTES)) return undefined;
  try {
    const parsed: unknown = JSON.parse(raw);
    return isRecord(parsed) ? parsed : undefined;
  } catch {
    return undefined;
  }
}

function stringField(record: Record<string, unknown> | undefined, key: string): string | undefined {
  const value = record?.[key];
  return typeof value === 'string' && value.length > 0 ? value : undefined;
}

function parseToolRow(text: string): {tool: SurfaceToolName; input: Record<string, unknown>; result?: Record<string, unknown>} | undefined {
  const firstNewline = text.indexOf('\n');
  if (firstNewline === -1) return undefined;
  const match = SURFACE_TOOL_RE.exec(text.slice(0, firstNewline));
  if (!match) return undefined;

  const inputIndex = text.indexOf(INPUT_MARKER, firstNewline);
  if (inputIndex === -1) return undefined;
  const inputStart = inputIndex + INPUT_MARKER.length;
  const resultIndex = text.indexOf(RESULT_MARKER, inputStart);

  const input = parseJsonSection(resultIndex === -1 ? text.slice(inputStart) : text.slice(inputStart, resultIndex));
  if (!input) return undefined;

  const result = resultIndex === -1 ? undefined : parseJsonSection(text.slice(resultIndex + RESULT_MARKER.length));
  return {tool: match[1] as SurfaceToolName, input, result};
}

function webReference(url: string, title?: string): SurfaceReferenceItem {
  const host = cleanLabel(new URL(url).host || url);
  return {
    target: {kind: 'url', value: url},
    label: (title ? cleanLabel(title) : '') || host,
  };
}

function extractToolReference(text: string, browserUris: Map<string, string>): SurfaceReferenceItem | undefined {
  const parsed = parseToolRow(text);
  if (!parsed) return undefined;
  const {tool, input, result} = parsed;

  if (tool === 'open_browser') {
    const rawUrl = stringField(input, 'url');
    const url = rawUrl ? canonicalWebUrl(rawUrl) : undefined;
    if (!url) return undefined;
    const resultUri = stringField(result, 'uri');
    if (resultUri && SURFACE_URI_RE.test(resultUri)) browserUris.set(resultUri, url);
    return webReference(url, stringField(result, 'title'));
  }

  if (tool === 'navigate') {
    const rawUrl = stringField(result, 'url') ?? stringField(input, 'url');
    const url = rawUrl ? canonicalWebUrl(rawUrl) : undefined;
    if (!url) return undefined;
    const inputUri = stringField(input, 'uri');
    if (inputUri && SURFACE_URI_RE.test(inputUri)) browserUris.set(inputUri, url);
    return webReference(url, stringField(result, 'title'));
  }

  if (tool === 'open_file') {
    const path = stringField(input, 'path');
    if (!path || !path.trim() || /[\p{Cc}\uD800-\uDFFF]/u.test(path)) return undefined;
    const basename = path.split(/[/\\]/).filter(Boolean).at(-1) ?? path;
    const label = cleanLabel(basename) || cleanLabel(path);
    return label ? {target: {kind: 'file', value: path}, label} : undefined;
  }

  const uri = stringField(input, 'uri');
  if (!uri || /[\p{Cc}\uD800-\uDFFF]/u.test(uri)) return undefined;
  const match = SURFACE_URI_RE.exec(uri);
  if (!match) return undefined;
  const [, server, address] = match;
  if (server === 'docs') return undefined;
  if (server === 'browser') {
    const url = browserUris.get(uri);
    return url ? webReference(url) : undefined;
  }
  const label = cleanLabel(address) || cleanLabel(uri);
  return label ? {target: {kind: 'surface', value: uri}, label} : undefined;
}

function isAbsolutePath(filePath: string): boolean {
  return filePath.startsWith('/') || filePath.startsWith('\\') || /^[A-Za-z]:[/\\]/.test(filePath);
}

function normalizePathForComparison(filePath: string, cwd?: string): string {
  const windowsStyle = /^[A-Za-z]:[/\\]/.test(filePath) || Boolean(cwd && /^[A-Za-z]:[/\\]/.test(cwd));
  const combined = !isAbsolutePath(filePath) && cwd ? `${cwd}/${filePath}` : filePath;
  const slashed = windowsStyle ? combined.replace(/\\/g, '/') : combined;
  const driveMatch = windowsStyle ? /^([A-Za-z]:)\/(.*)$/.exec(slashed) : null;
  const rootPrefix = driveMatch ? `${driveMatch[1].toLowerCase()}/` : slashed.startsWith('/') ? '/' : '';
  const body = driveMatch ? driveMatch[2] : slashed.startsWith('/') ? slashed.slice(1) : slashed;

  const segments: string[] = [];
  for (const segment of body.split('/')) {
    if (!segment || segment === '.') continue;
    if (segment === '..') {
      if (segments.length > 0 && segments[segments.length - 1] !== '..') segments.pop();
      else if (!rootPrefix) segments.push('..');
      continue;
    }
    segments.push(segment);
  }
  return `${rootPrefix}${segments.join('/')}`;
}

function targetKey(target: SurfacePreviewTarget, cwd?: string): string {
  if (target.kind === 'url') return `url:${canonicalWebUrl(target.value) ?? target.value}`;
  if (target.kind === 'file') return `file:${normalizePathForComparison(target.value, cwd)}`;
  return `surface:${target.value}`;
}

function collectAstUrls(node: MarkdownAstNode<never>, urls: string[]): void {
  if (node.type === 'link' || node.type === 'image') urls.push(node.url);
  if ('children' in node) {
    for (const child of node.children) collectAstUrls(child, urls);
  }
}

function collectMarkdownTargets(texts: readonly string[], cwd?: string): Set<string> {
  const linked = new Set<string>();
  for (const text of texts) {
    if (!text) continue;
    const root = parseMarkdownAst(text, {math: true});
    const urls: string[] = [];
    collectAstUrls(root, urls);
    for (const href of urls) {
      const target = surfaceTarget(href);
      if (target) linked.add(targetKey(target, cwd));
    }
  }
  return linked;
}

function sameReferences(a: readonly SurfaceReferenceItem[], b: readonly SurfaceReferenceItem[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i].label !== b[i].label || a[i].target.kind !== b[i].target.kind || a[i].target.value !== b[i].target.value) {
      return false;
    }
  }
  return true;
}

export function turnSurfaceReferences(
  messages: Transcript['messages'],
  options: {
    working: boolean;
    cwd?: string;
    previous?: ReadonlyMap<string, readonly SurfaceReferenceItem[]>;
  },
): ReadonlyMap<string, readonly SurfaceReferenceItem[]> {
  const {working, cwd, previous} = options;
  const browserUris = new Map<string, string>();
  const turns: {assistantTexts: string[]; lastAssistantId?: string; candidates: SurfaceReferenceItem[]}[] = [];
  let current = {assistantTexts: [] as string[], lastAssistantId: undefined as string | undefined, candidates: [] as SurfaceReferenceItem[]};

  for (const message of messages) {
    if (message.role === 'user') {
      if (current.lastAssistantId !== undefined) turns.push(current);
      current = {assistantTexts: [], lastAssistantId: undefined, candidates: []};
      continue;
    }
    if (message.role === 'assistant') {
      current.lastAssistantId = message.id;
      if (message.text) current.assistantTexts.push(message.text);
      continue;
    }
    if (message.role === 'tool' && message.activity?.status === 'done') {
      const ref = extractToolReference(message.text, browserUris);
      if (ref) current.candidates.push(ref);
    }
  }
  if (!working && current.lastAssistantId !== undefined) {
    turns.push(current);
  }

  const result = new Map<string, readonly SurfaceReferenceItem[]>();
  let unchanged = previous !== undefined;

  for (const turn of turns) {
    if (turn.candidates.length === 0 || turn.lastAssistantId === undefined) continue;
    const linked = collectMarkdownTargets(turn.assistantTexts, cwd);
    const seen = new Set<string>();
    const items: SurfaceReferenceItem[] = [];
    for (const candidate of turn.candidates) {
      const key = targetKey(candidate.target, cwd);
      if (linked.has(key) || seen.has(key)) continue;
      seen.add(key);
      items.push(candidate);
      if (items.length === MAX_TURN_REFERENCES) break;
    }
    if (items.length === 0) continue;
    const prevItems = previous?.get(turn.lastAssistantId);
    if (prevItems && sameReferences(prevItems, items)) {
      result.set(turn.lastAssistantId, prevItems);
    } else {
      result.set(turn.lastAssistantId, items);
      unchanged = false;
    }
  }

  if (unchanged && previous && result.size === previous.size) return previous;
  return result;
}
