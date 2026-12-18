export function parseProjectName(value: unknown): string {
  if (typeof value !== 'string' || value.length === 0 || value.length > 1024 || /[\0\uD800-\uDFFF]/u.test(value)) {
    throw new TypeError('Invalid project name');
  }
  return value;
}
