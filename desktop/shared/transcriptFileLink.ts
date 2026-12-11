import {isProjectFilePath} from './projectFiles';

// One %XX per pathname byte, plus an optional literal ./ prefix. The shared
// validator still enforces the actual decoded segment and byte limits.
const maxHrefLength = 3 * 4096 + 2;

export function parseTranscriptFileLink(href: string): string[] | undefined {
  if (href.length > maxHrefLength || /[?#]/.test(href)) return undefined;

  // Split before decoding so an encoded separator cannot create a new segment.
  // Encoded # and ? are filename characters, not URL fragments or queries.
  const segments = (href.startsWith('./') ? href.slice(2) : href).split('/');
  try {
    for (let i = 0; i < segments.length; i++) segments[i] = decodeURIComponent(segments[i]);
  } catch {
    return undefined;
  }
  return isProjectFilePath(segments) ? segments : undefined;
}
