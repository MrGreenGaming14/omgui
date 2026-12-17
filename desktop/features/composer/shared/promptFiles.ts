function normalizePromptFileExtension(name: string): string {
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
