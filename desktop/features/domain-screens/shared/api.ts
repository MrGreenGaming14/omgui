import type {ModelCatalogApi} from '../../session-controls/shared/api';

export interface ModelCatalog {
  models: {selector: string; name: string; provider: string}[];
  roles: {role: string; selector: string}[];
}
type ModelField = string | number | boolean;
export interface ModelOverride {selector: string; fields: Record<string, ModelField>}
interface ProviderEndpoint {id: string; baseUrl: string; api: string; models: string[]}
export interface CustomProvider extends ProviderEndpoint {
  auth: 'none' | 'apiKey' | 'oauth';
  apiKeyEnv: string | null;
}
type ProviderEdit = ProviderEndpoint & {auth: CustomProvider['auth'] | 'keep'; apiKeyEnv: string};
export interface HarnessDefault {harness: string; name: string; configPath: string; model: string; effort: string; efforts: string[]}
export interface ModelSettings {
  revision: string;
  stamp: string;
  catalogError: string | null;
  models: {selector: string; enabled: boolean}[];
  providers: {id: string; name: string; enabled: boolean}[];
  overrides: ModelOverride[];
  customProviders: CustomProvider[];
  harnesses: HarnessDefault[];
  apis: string[];
  overrideFields: {key: string; kind: 'text' | 'count' | 'flag'}[];
}
export type ModelSettingsChange =
  | {kind: 'model' | 'provider'; id: string; enabled: boolean}
  | {kind: 'override'; value: ModelOverride}
  | {kind: 'removeOverride' | 'removeCustomProvider'; id: string}
  | {kind: 'customProvider'; value: ProviderEdit}
  | {kind: 'harness'; id: string; beforeModel: string; beforeEffort: string; model: string; effort: string};

export interface AgentDraft {
  name: string; description: string; model: string[]; thinking: string; tools: string[]; spawns: string[]; body: string;
}
export interface AgentRef {id: string; revision: string}
interface AgentDefinition extends AgentRef {name: string; scope: 'user' | 'project'; enabled: boolean}
interface AgentDefinitions {agents: AgentDefinition[]; problems: string[]}
interface AgentChoices {tools: string[]; thinking: string[]; toolNotice: string | null}
export interface AgentTarget {session: string | null; projectToken: string | null}
export type AgentChange =
  | {kind: 'save'; base: AgentRef | null; template: AgentRef | null; replace: AgentRef | null; draft: AgentDraft}
  | {kind: 'enabled'; base: AgentRef; enabled: boolean}
  | {kind: 'delete'; base: AgentRef};

export interface ManagedRules {
  kind: 'managed'; name: string; description: string; allowed: string[]; disallowed: string[];
  notes: string; routing: {agent: string; note: string}[]; steps: string[]; blocks: {heading: string; text: string}[];
}
export type WorkflowRules = ManagedRules | {kind: 'none'} | {kind: 'external' | 'handWritten'; text: string};
export interface Workflow {role: string; models: string[]; rules: WorkflowRules}
interface Workflows {workflows: Workflow[]; revision: string}
export type WorkflowChange = {kind: 'save'; previousRole: string | null; workflow: Workflow} | {kind: 'delete'; role: string};

export interface DomainScreensApi extends ModelCatalogApi {
  modelsCatalog(): Promise<ModelCatalog>;
  modelsRefresh(): Promise<void>;
  modelsSettings(): Promise<ModelSettings>;
  modelsEdit(revision: string, change: ModelSettingsChange): Promise<ModelSettings | null>;
  agentDefinitions(target: AgentTarget): Promise<AgentDefinitions>;
  agentDefinitionDraft(target: AgentTarget, agent: AgentRef): Promise<AgentDraft>;
  agentDefinitionChoices(target: AgentTarget): Promise<AgentChoices>;
  agentDefinitionEdit(target: AgentTarget, change: AgentChange): Promise<{listing: AgentDefinitions; selected: string | null; draft: AgentDraft | null} | null>;
  workflowAgents(session: string | null, stamp: string | null): Promise<{stamp: string | null; agents: Pick<AgentDefinition, 'name' | 'enabled'>[]} | null>;
  workflowDefinitions(revision: string | null): Promise<Workflows | null>;
  workflowEdit(revision: string, change: WorkflowChange): Promise<Workflows | null>;
}
