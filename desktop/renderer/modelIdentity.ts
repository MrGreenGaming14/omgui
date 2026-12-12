import type {SessionControlState, SessionLaunchChoices} from '../shared/sessionControls';

export type ModelBrand = 'anthropic' | 'openai' | 'google' | 'mistral';

export interface ParsedModelId {
  provider: string | null;
  modelPath: string;
  upstreamVendor: string | null;
  leafId: string;
}

export interface ModelIdentity {
  brand: ModelBrand | null;
  provider: string | null;
  providerLabel: string | undefined;
}

export interface ModelPickerOptionPlan {
  value: string;
  displayLabel: string;
  description: string | undefined;
  brand: ModelBrand | null;
  searchLabel: string;
  isAction?: boolean;
}

export interface ModelControlPlan {
  effectiveModel: string | null;
  activeBrand: ModelBrand | null;
  inheritedModel: string | undefined;
  modelDefault: string;
  manualLabel: string;
  manualModel: boolean;
  hasModels: boolean;
  hasSearch: boolean;
  options: ModelPickerOptionPlan[];
  displayLabels: Map<string, string>;
}

const BRAND_LABELS: Record<ModelBrand, string> = {
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  google: 'Google',
  mistral: 'Mistral',
};

const FIRST_PARTY_PROVIDER_BRANDS: Record<string, ModelBrand> = {
  anthropic: 'anthropic',
  claude: 'anthropic',
  'claude-code': 'anthropic',
  openai: 'openai',
  'openai-codex': 'openai',
  'azure-openai': 'openai',
  'azure-openai-responses': 'openai',
  codex: 'openai',
  google: 'google',
  'google-ai': 'google',
  'google-gemini': 'google',
  'google-gemini-cli': 'google',
  gemini: 'google',
  'gemini-cli': 'google',
  mistral: 'mistral',
  mistralai: 'mistral',
};

const UPSTREAM_VENDOR_BRANDS: Record<string, ModelBrand> = {
  anthropic: 'anthropic',
  claude: 'anthropic',
  openai: 'openai',
  google: 'google',
  gemini: 'google',
  mistral: 'mistral',
  mistralai: 'mistral',
};

const KNOWN_PROVIDERS: Record<string, string> = {
  anthropic: 'Anthropic',
  claude: 'Claude',
  'claude-code': 'Claude Code',
  openai: 'OpenAI',
  'openai-codex': 'OpenAI Codex',
  'azure-openai': 'Azure OpenAI',
  'azure-openai-responses': 'Azure OpenAI',
  codex: 'Codex',
  google: 'Google',
  'google-ai': 'Google AI',
  'google-gemini': 'Google Gemini',
  'google-gemini-cli': 'Google Gemini',
  'google-vertex': 'Google Vertex',
  'google-antigravity': 'Google Antigravity',
  gemini: 'Gemini',
  'gemini-cli': 'Gemini CLI',
  mistral: 'Mistral',
  mistralai: 'Mistral',
  openrouter: 'OpenRouter',
  'amazon-bedrock': 'Amazon Bedrock',
  'aws-bedrock': 'AWS Bedrock',
  bedrock: 'Bedrock',
  vertex: 'Vertex AI',
  vertexai: 'Vertex AI',
  'vertex-ai': 'Vertex AI',
  'github-copilot': 'GitHub Copilot',
  xai: 'xAI',
  'x-ai': 'xAI',
  deepseek: 'DeepSeek',
  groq: 'Groq',
  together: 'Together',
  'together-ai': 'Together AI',
  togetherai: 'Together AI',
  fireworks: 'Fireworks',
  'fireworks-ai': 'Fireworks AI',
  perplexity: 'Perplexity',
  cerebras: 'Cerebras',
  cohere: 'Cohere',
  ollama: 'Ollama',
  lmstudio: 'LM Studio',
  'lm-studio': 'LM Studio',
  litellm: 'LiteLLM',
  opencode: 'OpenCode',
  antigravity: 'Antigravity',
  vercel: 'Vercel',
  huggingface: 'Hugging Face',
  azure: 'Azure',
};

const CLAUDE_FAMILY = /^claude(?:$|[-._:\s/])/;
const OPENAI_FAMILY = /^(?:gpt|chatgpt|o[134]|codex)(?:$|[-._:\s/])/;
const GOOGLE_FAMILY = /^gemini(?:$|[-._:\s/])/;
const MISTRAL_FAMILY = /^(?:mistral|mixtral|codestral|devstral|ministral|magistral|pixtral)(?:$|[-._:\s/])/;
const CLAUDE_CODE_BARE_ALIASES = /^(?:default|sonnet|opus|haiku|opusplan)(?:$|\[|[-._:\s])/;
const DOTTED_VENDOR_PREFIX = /^(?:[a-z]+(?:-[a-z]+)?\.)?(anthropic|openai|google|mistral)\./;

/**
 * Splits a model identifier using the same first-slash boundary as Rust's
 * `ModelRef::split`, plus any nested upstream vendor namespace used by proxies.
 */
export function parseModelId(id: string): ParsedModelId {
  const slash = id.indexOf('/');
  if (slash > 0 && slash < id.length - 1) {
    const provider = id.slice(0, slash);
    const modelPath = id.slice(slash + 1);
    const innerSlash = modelPath.indexOf('/');
    const upstreamVendor = innerSlash > 0 && innerSlash < modelPath.length - 1 ? modelPath.slice(0, innerSlash) : null;
    const leafId = modelPath.slice(modelPath.lastIndexOf('/') + 1);
    return {provider, modelPath, upstreamVendor, leafId};
  }
  return {provider: null, modelPath: id, upstreamVendor: null, leafId: id};
}

export function humanizeProvider(provider: string): string {
  const key = provider.toLowerCase();
  return Object.hasOwn(KNOWN_PROVIDERS, key) ? KNOWN_PROVIDERS[key] : provider;
}

function familyBrand(modelId: string): ModelBrand | null {
  const normalized = modelId.toLowerCase();
  if (CLAUDE_FAMILY.test(normalized)) return 'anthropic';
  if (OPENAI_FAMILY.test(normalized)) return 'openai';
  if (GOOGLE_FAMILY.test(normalized)) return 'google';
  if (MISTRAL_FAMILY.test(normalized)) return 'mistral';
  return null;
}

export function resolveModelBrand(id: string, harness?: string | null): ModelBrand | null {
  const trimmed = id.trim();
  if (!trimmed) return null;
  const {provider, modelPath, upstreamVendor, leafId} = parseModelId(trimmed);

  if (provider !== null) {
    const key = provider.toLowerCase();
    if (Object.hasOwn(FIRST_PARTY_PROVIDER_BRANDS, key)) return FIRST_PARTY_PROVIDER_BRANDS[key];

    // Proxies/aggregators may carry an explicit upstream author segment (e.g. openrouter/anthropic/...).
    // Never brand the proxy itself, and do not guess past a non-target explicit vendor.
    if (upstreamVendor !== null) {
      const key = upstreamVendor.toLowerCase();
      return Object.hasOwn(UPSTREAM_VENDOR_BRANDS, key) ? UPSTREAM_VENDOR_BRANDS[key] : null;
    }

    const dottedVendor = modelPath.toLowerCase().match(DOTTED_VENDOR_PREFIX)?.[1];
    if (dottedVendor && dottedVendor in UPSTREAM_VENDOR_BRANDS) {
      return UPSTREAM_VENDOR_BRANDS[dottedVendor];
    }

    return familyBrand(leafId);
  }

  const family = familyBrand(leafId);
  if (family) return family;

  if (harness === 'claude-code' && CLAUDE_CODE_BARE_ALIASES.test(leafId.toLowerCase())) {
    return 'anthropic';
  }

  return null;
}

export function resolveModelIdentity(id: string, harness?: string | null): ModelIdentity {
  const trimmed = id.trim();
  if (!trimmed) return {brand: null, provider: null, providerLabel: undefined};
  const {provider} = parseModelId(trimmed);
  const brand = resolveModelBrand(trimmed, harness);
  const providerLabel = provider !== null
    ? humanizeProvider(provider)
    : brand !== null ? BRAND_LABELS[brand] : undefined;
  return {brand, provider, providerLabel};
}

export function modelSearchLabel(displayName: string, id: string, providerLabel?: string): string {
  const parts: string[] = [];
  for (const part of [displayName, id, providerLabel]) {
    if (part && !parts.includes(part)) parts.push(part);
  }
  return parts.join('\n');
}

type NamedModels = readonly Pick<SessionControlState['models'][number], 'id' | 'name'>[];

export function modelDisplayName(id: string, models: NamedModels): string {
  const name = models.find(model => model.id === id)?.name;
  if (name && name !== id) return name;
  return (id.slice(id.lastIndexOf('/') + 1) || id).replace(/[-_]+/g, ' ')
    .replace(/^gpt\s+(?=\d)/i, 'GPT-').replace(/^gpt\b/i, 'GPT').replace(/\b[a-z]/g, letter => letter.toUpperCase());
}

export function buildModelControlPlan({
  state,
  draft,
  isDraft,
  needsModel,
  hasReset,
  emptyChoice,
  resetChoice,
}: {
  state: Pick<SessionControlState, 'harness' | 'model' | 'role' | 'roleModels' | 'bound' | 'modelUnavailable'> & {models: NamedModels};
  draft: SessionLaunchChoices | undefined;
  isDraft: boolean;
  needsModel: boolean;
  hasReset: boolean;
  emptyChoice: string;
  resetChoice: string;
}): ModelControlPlan {
  const model = isDraft ? draft?.model : state.model;
  const role = isDraft ? draft?.role : state.role;
  const roleModel = isDraft && role && Object.hasOwn(state.roleModels, role) ? state.roleModels[role].model : null;
  const effectiveModel = model ?? (role ? roleModel : state.model);
  const activeBrand = effectiveModel ? resolveModelBrand(effectiveModel, state.harness) : null;

  const options: ModelPickerOptionPlan[] = state.models.map(({id, name}) => {
    const displayLabel = name || id;
    const identity = resolveModelIdentity(id, state.harness);
    return {
      value: id,
      displayLabel,
      description: identity.providerLabel,
      brand: identity.brand,
      searchLabel: modelSearchLabel(displayLabel, id, identity.providerLabel),
    };
  });

  if (model && !options.some(option => option.value === model)) {
    const identity = resolveModelIdentity(model, state.harness);
    options.unshift({
      value: model,
      displayLabel: model,
      description: identity.providerLabel,
      brand: identity.brand,
      searchLabel: modelSearchLabel(model, model, identity.providerLabel),
    });
  }

  const inheritedModel = state.model && isDraft && !role
    ? options.find(option => option.value === state.model)?.displayLabel ?? state.model
    : undefined;
  const modelDefault = inheritedModel
    ? `Harness default (${inheritedModel})`
    : isDraft && role ? `From role ${role}${roleModel ? ` (${modelDisplayName(roleModel, state.models)})` : ''}` : 'Harness default';

  if (isDraft || !model) {
    const inheritedIdentity = inheritedModel && state.model
      ? resolveModelIdentity(state.model, state.harness)
      : undefined;
    options.unshift({
      value: emptyChoice,
      displayLabel: modelDefault,
      description: undefined,
      brand: inheritedIdentity?.brand ?? null,
      searchLabel: inheritedModel && state.model
        ? modelSearchLabel(modelDefault, state.model, inheritedIdentity?.providerLabel)
        : modelDefault,
    });
  }

  const hasModels = options.length > (isDraft || !model ? 1 : 0);
  const manualModel = Boolean(state.modelUnavailable && !state.bound);
  if (hasReset && !manualModel) {
    options.push({
      value: resetChoice,
      displayLabel: 'Undo change',
      description: undefined,
      brand: null,
      searchLabel: 'Undo change',
      isAction: true,
    });
  }

  const displayLabels = new Map(options.map(option => [option.value, option.displayLabel]));
  const manualLabel = effectiveModel
    ? modelDisplayName(effectiveModel, state.models)
    : needsModel ? 'Choose model' : modelDefault;

  return {
    effectiveModel,
    activeBrand,
    inheritedModel,
    modelDefault,
    manualLabel,
    manualModel,
    hasModels,
    hasSearch: options.length > 8,
    options,
    displayLabels,
  };
}
