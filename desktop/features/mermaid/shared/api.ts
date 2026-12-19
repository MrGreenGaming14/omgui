export type MermaidPreview =
  | {status: 'ready'; svg: string}
  | {status: 'too-large' | 'invalid' | 'failed'};

export interface MermaidApi {
  renderMermaidPreview(source: string): Promise<MermaidPreview>;
}
