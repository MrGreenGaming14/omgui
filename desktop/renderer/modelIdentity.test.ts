import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {SessionControlState} from '../shared/sessionControls';
import {buildModelControlPlan, humanizeProvider, parseModelId, resolveModelBrand, resolveModelIdentity} from './modelIdentity';

const baseState: SessionControlState = {
  harness: 'omp',
  model: null,
  role: null,
  roleModels: {},
  effort: null,
  effortSupported: true,
  mode: 'normal',
  planRequiresAsk: true,
  planUnavailable: null,
  permission: null,
  delegatedAccess: null,
  models: [],
  roles: [],
  permissions: [],
  bound: false,
  modelPending: false,
  permissionOnResume: false,
  modelUnavailable: null,
  rolesUnavailable: null,
};

test('parses qualified IDs matching ModelRef::split and extracts proxy author segments', () => {
  assert.deepEqual(parseModelId('anthropic/claude-sonnet-4-5'), {
    provider: 'anthropic',
    modelPath: 'claude-sonnet-4-5',
    upstreamVendor: null,
    leafId: 'claude-sonnet-4-5',
  });
  assert.deepEqual(parseModelId('openrouter/anthropic/claude-sonnet-4'), {
    provider: 'openrouter',
    modelPath: 'anthropic/claude-sonnet-4',
    upstreamVendor: 'anthropic',
    leafId: 'claude-sonnet-4',
  });
  assert.deepEqual(parseModelId('gpt-5.4'), {
    provider: null,
    modelPath: 'gpt-5.4',
    upstreamVendor: null,
    leafId: 'gpt-5.4',
  });
  assert.deepEqual(parseModelId('/leading-slash'), {
    provider: null,
    modelPath: '/leading-slash',
    upstreamVendor: null,
    leafId: '/leading-slash',
  });
});

test('resolves first-party providers and humanizes provider captions', () => {
  assert.deepEqual(resolveModelIdentity('anthropic/claude-sonnet-4-5', 'omp'), {
    brand: 'anthropic', provider: 'anthropic', providerLabel: 'Anthropic',
  });
  assert.deepEqual(resolveModelIdentity('openai/gpt-5.4', 'omp'), {
    brand: 'openai', provider: 'openai', providerLabel: 'OpenAI',
  });
  assert.deepEqual(resolveModelIdentity('openai-codex/gpt-5.3-codex', 'omp'), {
    brand: 'openai', provider: 'openai-codex', providerLabel: 'OpenAI Codex',
  });
  assert.deepEqual(resolveModelIdentity('google/gemini-2.5-pro', 'omp'), {
    brand: 'google', provider: 'google', providerLabel: 'Google',
  });
  assert.deepEqual(resolveModelIdentity('mistral/mistral-large-latest', 'omp'), {
    brand: 'mistral', provider: 'mistral', providerLabel: 'Mistral',
  });
  assert.equal(humanizeProvider('openrouter'), 'OpenRouter');
  assert.equal(humanizeProvider('my-custom-gw'), 'my-custom-gw');
});

test('handles proxies routing branded and unbranded models without branding the proxy itself', () => {
  assert.deepEqual(resolveModelIdentity('openrouter/anthropic/claude-sonnet-4', 'omp'), {
    brand: 'anthropic', provider: 'openrouter', providerLabel: 'OpenRouter',
  });
  assert.deepEqual(resolveModelIdentity('openrouter/openai/gpt-4o', 'omp'), {
    brand: 'openai', provider: 'openrouter', providerLabel: 'OpenRouter',
  });
  assert.deepEqual(resolveModelIdentity('openrouter/google/gemma-3-27b-it', 'omp'), {
    brand: 'google', provider: 'openrouter', providerLabel: 'OpenRouter',
  });
  assert.deepEqual(resolveModelIdentity('openrouter/mistralai/codestral-2501', 'omp'), {
    brand: 'mistral', provider: 'openrouter', providerLabel: 'OpenRouter',
  });
  assert.deepEqual(resolveModelIdentity('openrouter/meta-llama/llama-3.3-70b-instruct', 'omp'), {
    brand: null, provider: 'openrouter', providerLabel: 'OpenRouter',
  });
  assert.deepEqual(resolveModelIdentity('openrouter/deepseek/deepseek-r1', 'omp'), {
    brand: null, provider: 'openrouter', providerLabel: 'OpenRouter',
  });
  assert.deepEqual(resolveModelIdentity('openrouter/custom-author/claude-lookalike', 'omp'), {
    brand: null, provider: 'openrouter', providerLabel: 'OpenRouter',
  });
  assert.equal(resolveModelBrand('amazon-bedrock/us.anthropic.claude-sonnet-4-20250514-v1:0', 'omp'), 'anthropic');
  assert.equal(resolveModelBrand('amazon-bedrock/apac.anthropic.claude-sonnet-4-20250514-v1:0', 'omp'), 'anthropic');
  assert.equal(resolveModelBrand('google-vertex/claude-3-5-sonnet', 'omp'), 'anthropic');
  assert.deepEqual(resolveModelIdentity('my-proxy/claude-sonnet-4', 'omp'), {
    brand: 'anthropic', provider: 'my-proxy', providerLabel: 'my-proxy',
  });
  assert.deepEqual(resolveModelIdentity('my-proxy/unbranded-model', 'omp'), {
    brand: null, provider: 'my-proxy', providerLabel: 'my-proxy',
  });
});

test('handles bare IDs, harness aliases, Antigravity heterogeneity, and unknown IDs', () => {
  assert.deepEqual(resolveModelIdentity('claude-sonnet-4-5', 'claude-code'), {
    brand: 'anthropic', provider: null, providerLabel: 'Anthropic',
  });
  assert.deepEqual(resolveModelIdentity('default', 'claude-code'), {
    brand: 'anthropic', provider: null, providerLabel: 'Anthropic',
  });
  assert.deepEqual(resolveModelIdentity('sonnet[1m]', 'claude-code'), {
    brand: 'anthropic', provider: null, providerLabel: 'Anthropic',
  });
  assert.deepEqual(resolveModelIdentity('gpt-5.4', 'codex'), {
    brand: 'openai', provider: null, providerLabel: 'OpenAI',
  });
  assert.deepEqual(resolveModelIdentity('o4-mini', 'codex'), {
    brand: 'openai', provider: null, providerLabel: 'OpenAI',
  });
  assert.deepEqual(resolveModelIdentity('gemini-2.5-pro', 'antigravity'), {
    brand: 'google', provider: null, providerLabel: 'Google',
  });
  assert.deepEqual(resolveModelIdentity('claude-sonnet-4-5', 'antigravity'), {
    brand: 'anthropic', provider: null, providerLabel: 'Anthropic',
  });
  assert.deepEqual(resolveModelIdentity('gpt-oss-120b', 'antigravity'), {
    brand: 'openai', provider: null, providerLabel: 'OpenAI',
  });
  assert.deepEqual(resolveModelIdentity('custom-agy-model', 'antigravity'), {
    brand: null, provider: null, providerLabel: undefined,
  });
  assert.deepEqual(resolveModelIdentity('offline-smoke', 'codex'), {
    brand: null, provider: null, providerLabel: undefined,
  });
  assert.deepEqual(resolveModelIdentity('default', 'omp'), {
    brand: null, provider: null, providerLabel: undefined,
  });
});

test('buildModelControlPlan handles default, inherited, role, manual, uncatalogued, reset, and search filtering', () => {
  const catalog = [
    {id: 'anthropic/claude-sonnet-4-5', name: 'Claude Sonnet 4.5'},
    {id: 'openrouter/openai/gpt-4o', name: 'GPT-4o'},
    {id: 'openrouter/meta-llama/llama-3.3-70b', name: 'Llama 3.3 70B'},
    {id: 'google/gemini-2.5-pro', name: 'Gemini 2.5 Pro'},
    {id: 'mistral/mistral-large-latest', name: 'Mistral Large'},
    {id: 'my-gw/claude-haiku-4-5', name: 'Claude Haiku 4.5'},
    {id: 'my-gw/custom-7b', name: 'Custom 7B'},
    {id: 'openai/o3', name: 'o3'},
    {id: 'openai/o4-mini', name: 'o4-mini'},
  ];

  // Inherited draft default preserves brand mark and clean label
  const inherited = buildModelControlPlan({
    state: {...baseState, model: 'anthropic/claude-sonnet-4-5', models: catalog},
    draft: undefined,
    isDraft: true,
    needsModel: false,
    hasReset: false,
    emptyChoice: '\0',
    resetChoice: '\0reset-model',
  });
  assert.equal(inherited.effectiveModel, 'anthropic/claude-sonnet-4-5');
  assert.equal(inherited.activeBrand, 'anthropic');
  assert.equal(inherited.inheritedModel, 'Claude Sonnet 4.5');
  assert.equal(inherited.hasSearch, true);
  assert.equal(inherited.options[0].brand, 'anthropic');

  // Search matches display name, raw ID, and humanized provider while visible displayLabel stays clean
  const openRouterGpt = inherited.options.find(opt => opt.value === 'openrouter/openai/gpt-4o')!;
  assert.equal(openRouterGpt.displayLabel, 'GPT-4o');
  assert.equal(openRouterGpt.description, 'OpenRouter');
  assert.equal(openRouterGpt.brand, 'openai');
  assert.equal(openRouterGpt.searchLabel.toLowerCase().includes('openrouter/openai/gpt-4o'), true);
  assert.equal(openRouterGpt.searchLabel.toLowerCase().includes('openrouter'), true);
  assert.equal(openRouterGpt.searchLabel.toLowerCase().includes('gpt-4o'), true);

  const rawProviderModel = inherited.options.find(opt => opt.value === 'my-gw/custom-7b')!;
  assert.equal(rawProviderModel.description, 'my-gw');
  assert.equal(rawProviderModel.brand, null);

  // A role may select a different model from the harness default.
  const roleDraft = buildModelControlPlan({
    state: {...baseState, model: 'anthropic/claude-sonnet-4-5', models: catalog,
      roleModels: {review: {model: 'openai/o3', effort: 'high'}}},
    draft: {role: 'review'},
    isDraft: true,
    needsModel: false,
    hasReset: false,
    emptyChoice: '\0',
    resetChoice: '\0reset-model',
  });
  assert.equal(roleDraft.effectiveModel, 'openai/o3');
  assert.equal(roleDraft.activeBrand, 'openai');
  assert.equal(roleDraft.inheritedModel, undefined);
  assert.equal(roleDraft.modelDefault, 'From role review (o3)');

  // Manual ModelEntry derives brand when known and preserves unknown fallback
  const manualBranded = buildModelControlPlan({
    state: {...baseState, model: 'openrouter/anthropic/claude-sonnet-4', modelUnavailable: 'No RPC'},
    draft: undefined,
    isDraft: false,
    needsModel: false,
    hasReset: false,
    emptyChoice: '\0',
    resetChoice: '\0reset-model',
  });
  assert.equal(manualBranded.manualModel, true);
  assert.equal(manualBranded.activeBrand, 'anthropic');

  const manualSmoke = buildModelControlPlan({
    state: {...baseState, harness: 'codex', model: 'offline-smoke', modelUnavailable: 'Offline'},
    draft: undefined,
    isDraft: false,
    needsModel: false,
    hasReset: true,
    emptyChoice: '\0',
    resetChoice: '\0reset-model',
  });
  assert.equal(manualSmoke.manualLabel, 'Offline Smoke');
  assert.equal(manualSmoke.activeBrand, null);

  // Saved uncatalogued model + reset action
  const uncatalogued = buildModelControlPlan({
    state: {...baseState, model: 'openrouter/mistralai/mistral-large-latest', models: []},
    draft: undefined,
    isDraft: false,
    needsModel: false,
    hasReset: true,
    emptyChoice: '\0',
    resetChoice: '\0reset-model',
  });
  assert.equal(uncatalogued.activeBrand, 'mistral');
  assert.equal(uncatalogued.options[0].description, 'OpenRouter');
  assert.equal(uncatalogued.options.at(-1)?.isAction, true);
  assert.equal(uncatalogued.options.at(-1)?.brand, null);
});
