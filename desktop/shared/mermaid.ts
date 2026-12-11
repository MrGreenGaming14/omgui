const MAX_MERMAID_PREVIEW_BYTES = 8 * 1024;

export type MermaidPreview =
  | {status: 'ready'; svg: string}
  | {status: 'too-large' | 'invalid' | 'failed'};

export function isMermaidPreviewSource(source: string): boolean {
  return source.length <= MAX_MERMAID_PREVIEW_BYTES && (source.length <= MAX_MERMAID_PREVIEW_BYTES / 3 ||
    !/[^\x00-\x7f]/.test(source) || new TextEncoder().encode(source).length <= MAX_MERMAID_PREVIEW_BYTES);
}
