export const DETACHED_DOCUMENT_URL = 'about:blank';

export const DETACHED_DOCUMENT_RESOURCE_TYPES = ['stylesheet', 'font', 'image'] as const;

export function isDetachedDocumentResourceType(resourceType: string): resourceType is (typeof DETACHED_DOCUMENT_RESOURCE_TYPES)[number] {
  return (DETACHED_DOCUMENT_RESOURCE_TYPES as readonly string[]).includes(resourceType);
}

export function detachedDocumentCSP(locationURL: string): string {
  let assets = "'none'";
  try {
    const url = new URL(locationURL);
    if (url.protocol === 'file:') assets = "'self' file:";
    else if (url.protocol === 'http:' || url.protocol === 'https:') assets = `${url.origin} 'self'`;
  } catch {}
  return `default-src 'none'; script-src 'none'; style-src ${assets} 'unsafe-inline'; font-src ${assets} data:; img-src ${assets} data:; connect-src 'none'; media-src 'none'; frame-src 'none'; child-src 'none'; worker-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'`;
}
