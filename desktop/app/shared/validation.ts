export type Json = Record<string, unknown>;

export function isRecord(value: unknown): value is Json {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

export function record(value: unknown, label: string): Json {
  if (!isRecord(value)) throw new TypeError(`Invalid ${label}`);
  return value;
}

export function isPlainRecord(value: unknown): value is Json {
  if (!isRecord(value)) return false;
  const proto: unknown = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

export function plainRecord(value: unknown, label: string): Json {
  if (!isPlainRecord(value)) throw new TypeError(`Invalid ${label}`);
  return value;
}

type ReplyFields<T> = {[K in keyof T]: (value: unknown, label: string) => T[K]};
export type Decoded<F extends ReplyFields<Json>> = {[K in keyof F]: ReturnType<F[K]>};

export function project<T>(fields: ReplyFields<T>, value: unknown, label: string): T {
  const source = plainRecord(value, label);
  const result = {} as T;
  for (const key in fields) {
    if (Object.hasOwn(fields, key)) result[key] = fields[key](source[key], label);
  }
  return result;
}

export function oneOf<T extends string>(...choices: T[]) {
  return (value: unknown, label: string): T => {
    for (const choice of choices) {
      if (value === choice) return choice;
    }
    throw new TypeError(`Invalid ${label}`);
  };
}

export function hasExactKeys(value: unknown, keys: readonly string[], optional?: string): value is Json {
  if (!isPlainRecord(value)) return false;
  const own = Reflect.ownKeys(value);
  return own.length === keys.length + Number(optional !== undefined && Object.hasOwn(value, optional)) &&
    keys.every(key => Object.hasOwn(value, key));
}

export function exactRecord(value: unknown, keys: readonly string[], message: string, optional?: string): Json {
  if (!hasExactKeys(value, keys, optional)) throw new TypeError(message);
  return value;
}

export function flag(value: unknown, label: string): boolean {
  if (typeof value !== 'boolean') throw new TypeError(`Invalid ${label}`);
  return value;
}

export function isInt(value: unknown, min = 0, max = Infinity): value is number {
  return typeof value === 'number' && Number.isInteger(value) && value >= min && value <= max;
}

export function int(value: unknown, min: number, max: number, label: string): number {
  if (!isInt(value, min, max)) throw new TypeError(`Invalid ${label}`);
  return value;
}

export function nullableString(value: unknown): value is string | null {
  return value === null || typeof value === 'string';
}

export function stringOrNull(value: unknown, label: string): string | null {
  if (!nullableString(value)) throw new TypeError(`Invalid ${label}`);
  return value;
}

export function text(value: unknown, label: string, max = 4_096): string {
  if (typeof value !== 'string' || value.length > max) throw new TypeError(`Invalid ${label}`);
  return value;
}

export function plainText(value: unknown, max: number, label: string): string {
  if (typeof value !== 'string' || value.length > max || /[\p{Cc}\uD800-\uDFFF]/u.test(value)) {
    throw new TypeError(`Invalid ${label}`);
  }
  return value;
}

export function nonBlankInput(value: unknown, max: number, label: string): string {
  if (typeof value !== 'string' || !value.trim() || value.length > max || /[\0\uD800-\uDFFF]/u.test(value)) {
    throw new TypeError(`Invalid ${label}`);
  }
  return value;
}

export function parseStream(value: unknown): string {
  if (typeof value !== 'string' || !value || value.length > 128) throw new TypeError('Invalid transcript stream');
  return value;
}

export function hexToken(value: unknown, label: string): string {
  if (typeof value !== 'string' || !/^[0-9a-f]{32}$/.test(value)) throw new TypeError(`Invalid ${label}`);
  return value;
}

export function utf8Length(text: string) {
  let bytes = 0;
  for (const char of text) {
    const point = char.codePointAt(0)!;
    bytes += point < 0x80 ? 1 : point < 0x800 ? 2 : point < 0x10000 ? 3 : 4;
  }
  return bytes;
}

const utf8 = new TextEncoder();

export function fitsUtf8(value: string, maxBytes: number): boolean {
  return value.length <= maxBytes && (value.length <= maxBytes / 3 ||
    !/[^\x00-\x7f]/.test(value) || utf8.encode(value).length <= maxBytes);
}

export function utf8Text(value: unknown, maxBytes: number, label: string): string {
  if (typeof value !== 'string' || /[\0\uD800-\uDFFF]/u.test(value) || !fitsUtf8(value, maxBytes)) {
    throw new TypeError(`Invalid ${label}`);
  }
  return value;
}
