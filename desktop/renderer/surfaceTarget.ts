import {isRasterLink} from '../shared/localImage';
import {SURFACE_DOCUMENT_EXTENSIONS, SURFACE_HTML_EXTENSIONS, type SurfacePreviewTarget} from '../shared/surfaces';

const formats = new Set<string>([...SURFACE_DOCUMENT_EXTENSIONS, ...SURFACE_HTML_EXTENSIONS]);
// Browser tab<N> and docs/<N> counters are reused across lifetimes, so transcripts must not persist them.
const ephemeralSurface = /^surface:\/\/(?:browser\/tab\d+|docs\/\d+)$/u;

export function surfaceTarget(href: string): SurfacePreviewTarget | undefined {
  if (/^surface:\/\/[^/]+\/.+/u.test(href)) {
    return ephemeralSurface.test(href) ? undefined : {kind: 'surface', value: href};
  }
  if (/^https?:\/\//i.test(href)) {
    try {
      const url = new URL(href);
      if (!url.username && !url.password) return {kind: 'url', value: url.href};
    } catch { /* An invalid address remains ordinary text. */ }
    return;
  }
  if (/^(?:\/\/|[a-z]+:\/\/)|[?#]|%2f|%5c/i.test(href)) return;
  try {
    const value = decodeURIComponent(href);
    const extension = value.slice(value.lastIndexOf('.') + 1).toLowerCase();
    if (value.includes('.') && formats.has(extension) && !isRasterLink(href)) return {kind: 'file', value};
  } catch { /* Invalid percent escapes are not file references. */ }
}
