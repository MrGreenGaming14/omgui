export const MAX_PROMPT_IMAGE_COUNT = 8;
export const MAX_PROMPT_IMAGE_BYTES = 16 * 1024 * 1024;

export const MAX_PROMPT_FILE_COUNT = 16;
export const MAX_PROMPT_FILE_BYTES = 32 * 1024 * 1024;
export const MAX_PROMPT_FILE_NAME_BYTES = 255;

export const PNG_SIGNATURE = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a] as const;

const INVALID_FILE_CHARS = /[/\\<>:"|?*]/;
const CONTROL_OR_FORMAT_CHARS = /[\p{Cc}\p{Cf}\p{Cs}\p{Zl}\p{Zp}]/u;
const WINDOWS_RESERVED_DEVICE = /^(?:aux|con|nul|prn|com[1-9]|lpt[1-9])$/i;
const UTF8 = new TextEncoder();

export function hasPngSignature(bytes: Uint8Array): boolean {
  return bytes.length >= PNG_SIGNATURE.length && PNG_SIGNATURE.every((byte, index) => bytes[index] === byte);
}

export function validatePromptFileName(name: string): string | undefined {
  if (typeof name !== 'string' || !name) return 'Attached file name must not be empty.';
  if (name.trim() !== name) return 'Attached file name must not have leading or trailing whitespace.';
  if (name === '.' || name === '..' || name.endsWith('.')) return 'Attached file name is invalid.';
  if (INVALID_FILE_CHARS.test(name)) return 'Attached file name contains disallowed path or reserved characters.';
  if (CONTROL_OR_FORMAT_CHARS.test(name)) return 'Attached file name contains disallowed control or formatting characters.';
  const stem = name.split('.', 1)[0];
  if (WINDOWS_RESERVED_DEVICE.test(stem)) return 'Attached file name uses a reserved system device name.';
  if (UTF8.encode(name).byteLength > MAX_PROMPT_FILE_NAME_BYTES) {
    return `Attached file name must be at most ${MAX_PROMPT_FILE_NAME_BYTES} bytes.`;
  }
  return undefined;
}
