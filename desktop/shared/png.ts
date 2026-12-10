// Inspect the fixed PNG header before handing compressed data to a decoder.
export function pngSize(header: Uint8Array): {width: number; height: number} | null {
  if (header.byteLength < 33) return null;
  const view = new DataView(header.buffer, header.byteOffset, header.byteLength);
  if (view.getUint32(0) !== 0x89504e47 || view.getUint32(4) !== 0x0d0a1a0a
    || view.getUint32(8) !== 13 || view.getUint32(12) !== 0x49484452) return null;
  const width = view.getUint32(16), height = view.getUint32(20);
  if (!width || !height || width > 8192 || height > 8192 || width * height > 16_777_216) return null;
  return {width, height};
}
