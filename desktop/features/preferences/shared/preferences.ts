export const MAX_RULE_BYTES = 256 * 1024;
export const CHAT_LINE_LENGTH_MIN = 20;
export const CHAT_LINE_LENGTH_MAX = 480;
export const CHAT_TEXT_SIZE_MIN = 80;
export const CHAT_TEXT_SIZE_MAX = 200;
export const CHAT_TEXT_SIZE_STEP = 10;
export const CHAT_TEXT_SIZE_DEFAULT = 100;

const maxInteropLimit = '9223372036854775807';
export function parseInteropLimit(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  const text = value.trim();
  if (!/^\+?\d+$/.test(text)) return null;
  const digits = text.replace(/^\+?0*/, '') || '0';
  return digits.length < maxInteropLimit.length ||
    digits.length === maxInteropLimit.length && digits <= maxInteropLimit ? digits : null;
}
