export function detachedDocumentCSP(locationURL: string): string {
  let assets = "'none'";
  try {
    const url = new URL(locationURL);
    if (url.protocol === 'file:') assets = "'self' file:";
    else if (url.protocol === 'http:' || url.protocol === 'https:') assets = `${url.origin} 'self'`;
  } catch {}
  return `default-src 'none'; script-src 'none'; style-src ${assets} 'unsafe-inline'; font-src ${assets} data:; img-src ${assets} data:; connect-src 'none'; media-src 'none'; frame-src 'none'; child-src 'none'; worker-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'`;
}
