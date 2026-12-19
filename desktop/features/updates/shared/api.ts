export const updateProductNames = {
  app: 'Oh My GUI', omp: 'omp', claude: 'Claude Code', codex: 'Codex', agy: 'Antigravity', opencode: 'OpenCode',
} as const;
type UpdateProductId = keyof typeof updateProductNames;
export type ManagedUpdateProduct = Exclude<UpdateProductId, 'opencode'>;
export type UpdateChannel = 'stable' | 'nightly';

export interface UpdateGateReport {
  from: string;
  to: string;
  checks: {label: string; verdict: 'pass' | 'harmful' | 'unrun'; details: string[]}[];
}

export interface UpdateProduct {
  id: UpdateProductId;
  label: string;
  source: string;
  current: string | null;
  installed: string;
  offered: string | null;
  newest: string | null;
  changelog: string;
  lastCheckUnix: number | null;
  staged: string[];
  held: string | null;
  action: 'download' | 'install' | null;
  blocked: string | null;
  gateReport: UpdateGateReport | null;
  error: string | null;
}

export interface UpdatesOverview {
  products: UpdateProduct[];
  previousAppVersion: string | null;
  restoredAppVersion: string | null;
  channel: UpdateChannel;
  checkIntervalSecs: number;
  githubRequestsLeft: number | null;
  warnings: string[];
}

export interface UpdatesApi {
  updatesOverview(): Promise<UpdatesOverview>;
  updatesCheck(): Promise<UpdatesOverview>;
  updatesSetChannel(channel: UpdateChannel): Promise<UpdatesOverview>;
  updatesDownload(id: ManagedUpdateProduct, version: string): Promise<UpdatesOverview>;
  updatesInstall(id: ManagedUpdateProduct, version: string): Promise<UpdatesOverview | null>;
  updatesRestoreApp(version: string): Promise<null>;
}
