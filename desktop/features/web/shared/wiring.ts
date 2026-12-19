function base64(bytes: Uint8Array): string {
  if (typeof Buffer !== 'undefined') return Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString('base64');
  let text = '';
  for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(text);
}

export function encodeWire(value: unknown): string {
  return JSON.stringify(value, function (key, item) {
    if (item === undefined && Array.isArray(this)) return '~u';
    if (typeof item === 'string' && item.startsWith('~')) return '~' + item;
    if (item && typeof item === 'object' && this[key] instanceof Uint8Array) return '~b' + base64(this[key]);
    return item;
  });
}

export function decodeWire(text: string): unknown {
  return JSON.parse(text, (_, item) => {
    if (typeof item !== 'string' || !item.startsWith('~')) return item;
    if (item.startsWith('~~')) return item.slice(1);
    if (item === '~u') return undefined;
    if (!item.startsWith('~b')) throw new TypeError('Invalid web data');
    const data = item.slice(2);
    if (typeof Buffer !== 'undefined') return Buffer.from(data, 'base64');
    const binary = atob(data);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < bytes.length; i++) bytes[i] = binary.charCodeAt(i);
    return bytes;
  });
}
