import {isProjectFilePath} from './projectFiles';

const maxHrefLength = 3 * 4096 + 2;

export function parseTranscriptFileLink(href: string): string[] | undefined {
  if (href.length > maxHrefLength || /[?#]/.test(href)) return undefined;

  const segments = (href.startsWith('./') ? href.slice(2) : href).split('/');
  try {
    for (let i = 0; i < segments.length; i++) segments[i] = decodeURIComponent(segments[i]);
  } catch {
    return undefined;
  }
  return isProjectFilePath(segments) ? segments : undefined;
}
