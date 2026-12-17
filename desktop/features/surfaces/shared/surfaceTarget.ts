import {SURFACE_DOCUMENT_EXTENSIONS, SURFACE_HTML_EXTENSIONS, type SurfacePreviewTarget} from './surfaces';

const formats = new Set<string>([...SURFACE_DOCUMENT_EXTENSIONS, ...SURFACE_HTML_EXTENSIONS]);
const ephemeralSurface = /^surface:\/\/(?:browser\/tab\d+|docs\/\d+)$/u;

interface SurfaceTargetOptions {
  readonly isRasterLink: (href: string) => boolean;
}

export function resolveSurfaceTarget(href: string, {isRasterLink}: SurfaceTargetOptions): SurfacePreviewTarget | undefined {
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
