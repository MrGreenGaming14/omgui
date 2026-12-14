import assert from 'node:assert/strict';
import {test} from 'node:test';
import {buildModelControlPlan, parseModelId, resolveModelIdentity} from './modelIdentity';

const planDefaults: Parameters<typeof buildModelControlPlan>[0] = {
  state: {harness: 'omp', model: null, role: null, roleModels: {}, models: [], bound: false, modelUnavailable: null},
  draft: undefined,
  isDraft: false,
  needsModel: false,
  hasReset: false,
  emptyChoice: '\0',
  resetChoice: '\0reset-model',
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

test('provider captions identify the router while brands identify the model author', () => {
  for (const [id, brand, provider, providerLabel] of [
    ['anthropic/claude-sonnet-4-5', 'anthropic', 'anthropic', 'Anthropic'],
    ['openai/gpt-5.4', 'openai', 'openai', 'OpenAI'],
    ['openai-codex/gpt-5.3-codex', 'openai', 'openai-codex', 'OpenAI Codex'],
    ['google/gemini-2.5-pro', 'google', 'google', 'Google'],
    ['mistral/mistral-large-latest', 'mistral', 'mistral', 'Mistral'],
    ['openrouter/anthropic/claude-sonnet-4', 'anthropic', 'openrouter', 'OpenRouter'],
    ['openrouter/openai/gpt-4o', 'openai', 'openrouter', 'OpenRouter'],
    ['openrouter/google/gemma-3-27b-it', 'google', 'openrouter', 'OpenRouter'],
    ['openrouter/mistralai/codestral-2501', 'mistral', 'openrouter', 'OpenRouter'],
    ['openrouter/custom-author/claude-lookalike', null, 'openrouter', 'OpenRouter'],
    ['amazon-bedrock/us.anthropic.claude-sonnet-4-20250514-v1:0', 'anthropic', 'amazon-bedrock', 'Amazon Bedrock'],
    ['google-vertex/claude-3-5-sonnet', 'anthropic', 'google-vertex', 'Google Vertex'],
    ['my-proxy/claude-sonnet-4', 'anthropic', 'my-proxy', 'my-proxy'],
    ['my-proxy/unbranded-model', null, 'my-proxy', 'my-proxy'],
  ] as const) {
    assert.deepEqual(resolveModelIdentity(id, 'omp'), {brand, provider, providerLabel}, id);
  }
});

test('handles bare IDs, harness aliases, Antigravity heterogeneity, and unknown IDs', () => {
  for (const [id, harness, brand, providerLabel] of [
    ['default', 'claude-code', 'anthropic', 'Anthropic'],
    ['sonnet[1m]', 'claude-code', 'anthropic', 'Anthropic'],
    ['gpt-5.4', 'codex', 'openai', 'OpenAI'],
    ['o4-mini', 'codex', 'openai', 'OpenAI'],
    ['gemini-2.5-pro', 'antigravity', 'google', 'Google'],
    ['claude-sonnet-4-5', 'antigravity', 'anthropic', 'Anthropic'],
    ['gpt-oss-120b', 'antigravity', 'openai', 'OpenAI'],
    ['custom-agy-model', 'antigravity', null, undefined],
    ['default', 'omp', null, undefined],
  ] as const) {
    assert.deepEqual(resolveModelIdentity(id, harness), {brand, provider: null, providerLabel}, `${harness}/${id}`);
  }
});

test('model picker plans preserve inherited, role, manual and uncatalogued choices', () => {
  const defaultModel = 'anthropic/claude-sonnet-4-5';
  const bedrockModel = 'amazon-bedrock/us.anthropic.claude-v1:0';
  const catalog = [
    {id: defaultModel, name: 'Claude Sonnet 4.5'},
    {id: bedrockModel, name: 'Long Context'},
    {id: 'openai/o3', name: 'o3'},
  ];
  const state = {...planDefaults.state, model: defaultModel, models: catalog,
    roleModels: {review: {model: 'openai/o3', effort: 'high'}}};
  const inherited = buildModelControlPlan({...planDefaults, state, isDraft: true});
  assert.equal(inherited.effectiveModel, defaultModel);
  assert.equal(inherited.activeBrand, 'anthropic');
  assert.equal(inherited.inheritedModel, 'Claude Sonnet 4.5');
  assert.equal(inherited.options[0].brand, 'anthropic');

  const bedrock = inherited.options.find(option => option.value === bedrockModel)!;
  assert.equal(bedrock.displayLabel, 'Long Context');
  assert.equal(bedrock.description, 'Amazon Bedrock');
  assert.equal(bedrock.brand, 'anthropic');
  assert.deepEqual(bedrock.searchLabel.split('\n'), ['Long Context', bedrockModel, 'Amazon Bedrock']);

  const role = buildModelControlPlan({...planDefaults, state, isDraft: true, draft: {role: 'review'}});
  assert.equal(role.effectiveModel, 'openai/o3');
  assert.equal(role.activeBrand, 'openai');
  assert.equal(role.inheritedModel, undefined);
  assert.equal(role.modelDefault, 'From role review (o3)');

  for (const [model, label, brand] of [
    ['openrouter/anthropic/claude-sonnet-4', 'Claude Sonnet 4', 'anthropic'],
    ['offline-smoke', 'Offline Smoke', null],
  ] as const) {
    const manual = buildModelControlPlan({...planDefaults, hasReset: true,
      state: {...planDefaults.state, model, modelUnavailable: 'Unavailable'}});
    assert.equal(manual.manualModel, true, model);
    assert.equal(manual.manualLabel, label, model);
    assert.equal(manual.activeBrand, brand, model);
    assert.ok(!manual.options.some(option => option.isAction), model);
  }

  const saved = 'openrouter/mistralai/mistral-large-latest';
  const uncatalogued = buildModelControlPlan({...planDefaults, hasReset: true, state: {...planDefaults.state, model: saved}});
  assert.equal(uncatalogued.activeBrand, 'mistral');
  assert.equal(uncatalogued.options[0].value, saved);
  assert.equal(uncatalogued.options[0].description, 'OpenRouter');
  const reset = uncatalogued.options.at(-1);
  assert.equal(reset?.value, planDefaults.resetChoice);
  assert.equal(reset?.isAction, true);
  assert.equal(reset?.brand, null);
});

test('picker search appears only when there are more than eight choices', () => {
  const models = Array.from({length: 8}, (_, i) => ({id: `provider/model-${i}`, name: `Model ${i}`}));
  const plan = buildModelControlPlan({...planDefaults, state: {...planDefaults.state, models, model: models[0].id}});
  assert.equal(plan.hasSearch, false);
  assert.equal(buildModelControlPlan({...planDefaults, state: {...planDefaults.state, models}, isDraft: true}).hasSearch, true);
});
