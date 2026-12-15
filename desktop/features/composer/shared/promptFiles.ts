export const MAX_PROMPT_FILES = 16;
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

export function isValidPromptFileName(name: string): boolean {
  return validatePromptFileName(name) === undefined;
}

export function normalizePromptFileExtension(name: string): string {
  const dot = name.lastIndexOf('.');
  if (dot <= 0 || dot === name.length - 1) return '';
  const ext = name.slice(dot).toLowerCase();
  return ext === '.xslx' ? '.xlsx' : ext;
}

const CODE_OR_TEXT_EXTENSIONS = new Set([
  '.txt', '.md', '.markdown', '.rst', '.log', '.csv', '.tsv',
  '.ts', '.tsx', '.js', '.jsx', '.mjs', '.cjs',
  '.rs', '.py', '.go', '.java', '.kt', '.kts', '.swift',
  '.c', '.cc', '.cpp', '.cxx', '.h', '.hh', '.hpp',
  '.cs', '.rb', '.php', '.lua', '.pl', '.r', '.scala',
  '.sh', '.bash', '.zsh', '.fish', '.ps1', '.bat', '.cmd',
  '.json', '.jsonc', '.toml', '.yaml', '.yml', '.ini', '.conf', '.cfg', '.env',
  '.xml', '.html', '.htm', '.css', '.scss', '.less', '.sql', '.graphql', '.proto',
]);

export function describePromptFileType(name: string): string {
  const ext = normalizePromptFileExtension(name);
  switch (ext) {
    case '.txt':
      return 'Text file';
    case '.ppt':
      return 'Legacy PowerPoint (.ppt)';
    case '.pptx':
      return 'PowerPoint (.pptx)';
    case '.docx':
      return 'Word document (.docx)';
    case '.xlsx':
      return 'Excel spreadsheet (.xlsx)';
    case '.pdf':
      return 'PDF document';
    case '':
      return 'Code / text';
    default:
      return CODE_OR_TEXT_EXTENSIONS.has(ext) ? 'Code / text' : 'File reference';
  }
}

export function formatFileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(bytes < 10 * 1024 ? 1 : 0)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}
