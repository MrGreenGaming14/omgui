export const PLUGIN_HARNESSES = ['codex', 'claude', 'omp', 'antigravity', 'opencode'] as const;
export type PluginHarness = (typeof PLUGIN_HARNESSES)[number];
export const PLUGIN_ACTIONS = ['addMarketplace', 'install', 'update', 'remove', 'enable', 'disable'] as const;
export type PluginActionKind = (typeof PLUGIN_ACTIONS)[number];
export type ServerAction = 'start' | 'stop' | 'restart' | 'remove';
export type Availability = 'ready' | 'notConfigured' | 'unavailable';

export interface ProviderStatus {kind: string; label: string; availability: Availability; detail: string}
export interface ToolRow {name: string; description: string; enabled: boolean; details: ProviderStatus[]}
export interface ToolGroup {key: 'harness' | 'app'; title: string; tools: ToolRow[]; note: string | null}
export interface ServerRow {
  name: string;
  transport: string;
  status: 'running' | 'starting' | 'stopped' | 'error';
  error: string | null;
  hosted: boolean;
  surface: boolean;
  note: string | null;
  tools: ToolRow[];
}
export interface RemoteHostRow {
  alias: string;
  host: string;
  user: string | null;
  port: number | null;
  proxyJump: string | null;
  allowedPaths: string[];
  readOnly: boolean;
  commands: boolean;
  autoApprove: boolean;
}
export interface PeerRow {key: string; name: string; builtin: boolean; tools: [string, string][]}
export interface HostPrompt {id: number; title: string; body: string; options: string[]}
export type HostPromptAnswer = 'Trust' | 'Reject';
export interface ToolsSnapshot {
  project: string;
  projects: string[];
  groups: ToolGroup[];
  servers: ServerRow[];
  serversError: string | null;
  hosts: RemoteHostRow[];
  peers: PeerRow[];
  peersError: string | null;
}
export interface ToolId {server: string; tool: string}
export interface FormResult {errors?: Record<string, string>; notice?: string | null}
export interface ServerForm {name: string; http: boolean; command: string; url: string}
export interface HostForm {alias: string; hostname: string; user: string; port: string}
export interface HostLimits {readOnly: boolean; commands: boolean; autoApprove: boolean; allowedPaths: string[]}
export type HostLimitsResult = {status: 'canceled'} | {status: 'saved'; notice: string | null};
export interface ImportRow {index: number; app: string; file: string; name: string; exists: boolean}
export interface ImportScan {scan: number; entries: ImportRow[]; errors: string[]}
export interface ImportResult {index: number; outcome: 'imported' | 'duplicate' | 'unsupported'; detail: string}
export interface AuditRow {id: number; atMs: number; sessionId: string; action: string; target: string; outcome: string; detail: string}

export interface Capability {kind: PluginActionKind; label: string; mode: 'native' | 'handoff' | 'unavailable'; text: string | null}
export interface PluginDetails {
  components: {kind: string; label: string; name: string}[] | null;
  componentsError: string | null;
  facts: [string, string][];
  warnings: string[];
}
export interface PluginRow {
  id: string;
  name: string;
  catalog: string | null;
  version: string | null;
  scope: string | null;
  description: string | null;
  publisher: string | null;
  homepage: string | null;
  source: string | null;
  installed: 'no' | 'enabled' | 'disabled' | 'installed' | 'configured';
  details: PluginDetails | null;
  capabilities: Capability[];
}
export interface PluginListing {harness: PluginHarness; label: string; cwd: string; rows: PluginRow[]; notices: string[]; capabilities: Capability[]}
export interface PluginAction {harness: PluginHarness; kind: PluginActionKind; target: string; scope: string | null; previous?: string}
export interface PluginPreview {
  id: number;
  harness: PluginHarness;
  label: string;
  kind: PluginActionKind;
  title: string;
  operation: 'command' | 'config';
  command: string;
  cwd: string;
  effects: string[];
  warnings: string[];
  reload: string | null;
}
export interface PluginOutcome {harness: PluginHarness; ok: boolean; summary: string; code: number | null; stderr: string; reload: string | null}

export interface SandboxSettings {
  dockerImage: string;
  dockerNetwork: boolean;
  firecrackerKernel: string;
  firecrackerRootfs: string;
  vmDisk: string;
  vmKernel: string;
  sshHosts: string[];
}
type SandboxRunState = 'running' | 'finished' | 'failed';
export interface SandboxRun {
  run: number;
  parent: string;
  worker: string;
  kind: string;
  label: string;
  task: string;
  isolated: boolean;
  workspace: string;
  state: SandboxRunState;
  error: string | null;
  files: number;
  added: number;
  removed: number;
  pending: boolean;
  applied: boolean;
}
interface SandboxFile {path: string; added: number; removed: number; binary: boolean}
export interface SandboxRunDetail {
  run: number;
  parent: string;
  worker: string;
  kind: string;
  label: string;
  task: string;
  isolated: boolean;
  workspace: string;
  state: SandboxRunState;
  error: string | null;
  finalMessage: string | null;
  files: SandboxFile[];
  filesTotal: number;
  patch: string | null;
  patchTruncated: boolean;
  pending: boolean;
  applied: boolean;
}
export interface SandboxSnapshot {
  settings: SandboxSettings;
  revision: string;
  defaultImage: string;
  isolationBackend: 'ovnfs' | 'git worktree';
  statuses: ProviderStatus[];
  runs: SandboxRun[];
}

export interface ToolsApi {
  toolsSnapshot(project: string, harness: string | null): Promise<ToolsSnapshot>;
  toolsSetEnabled(project: string, tools: ToolId[], enabled: boolean): Promise<void>;
  toolsServerAction(name: string, action: ServerAction): Promise<void>;
  toolsAddServer(form: ServerForm): Promise<FormResult | null>;
  toolsImportScan(project: string): Promise<ImportScan>;
  toolsImportSubmit(scan: number, indices: number[]): Promise<ImportResult[]>;
  toolsAddHost(form: HostForm): Promise<FormResult>;
  toolsImportSshHosts(): Promise<string | null>;
  toolsRemoveHost(alias: string): Promise<void>;
  toolsSaveLimits(alias: string, limits: HostLimits): Promise<HostLimitsResult>;
  toolsAudit(alias: string): Promise<AuditRow[]>;
  toolsHostPrompts(): Promise<HostPrompt[]>;
  toolsAnswerHostPrompt(id: number, value: HostPromptAnswer): Promise<void>;
  toolsPlugins(harness: PluginHarness, project: string, available: boolean): Promise<PluginListing>;
  toolsPluginDetails(harness: PluginHarness, project: string, plugin: string, scope: string | null): Promise<PluginDetails>;
  toolsPluginPreview(project: string, action: PluginAction): Promise<PluginPreview>;
  toolsPluginCancel(id: number): Promise<void>;
  toolsPluginRun(id: number): Promise<PluginOutcome | null>;
  toolsOpenAgyMarketplace(): Promise<void>;
  sandboxSnapshot(recheck: boolean): Promise<SandboxSnapshot>;
  sandboxSave(settings: SandboxSettings, revision: string): Promise<boolean>;
  sandboxRunDetail(run: number): Promise<SandboxRunDetail>;
  sandboxRunApply(run: number): Promise<SandboxRunDetail | null>;
}

export const toolGestures = {
  tools: [
    'toolsAddServer', 'toolsImportSubmit', 'toolsServerAction', 'toolsPluginRun',
    'toolsOpenAgyMarketplace', 'toolsAnswerHostPrompt', 'toolsSaveLimits', 'sandboxSave', 'sandboxRunApply',
  ],
  sandbox: ['sandboxSave', 'sandboxRunApply'],
} as const;
