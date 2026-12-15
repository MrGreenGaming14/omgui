import type {SessionControlState, SessionLaunchChoices} from '../shared/sessionControls';

// omp's RPC exits before returning structured model data in this case. Other
// catalog failures (and other adapters' deferred catalogs) don't prove that a
// launch will fail.
export function missingOmpDefault(harness: string | null, catalogError?: string | null) {
  return harness === 'omp' && /\bno default model selected\b/i.test(catalogError ?? '');
}

export function isOmpModelId(model: string) {
  const slash = model.indexOf('/');
  return slash > 0 && slash < model.length - 1;
}

function listedModel(state: SessionControlState, model: string | null | undefined) {
  return Boolean(model && isOmpModelId(model) && state.models.some(entry => entry.id === model));
}

export function ompDraftChoiceAvailable(state: SessionControlState, choices?: SessionLaunchChoices) {
  if (choices?.model) return listedModel(state, choices.model);
  if (choices?.role) {
    const role = Object.hasOwn(state.roleModels, choices.role) ? state.roleModels[choices.role] : undefined;
    return state.roles.includes(choices.role) && listedModel(state, role?.model);
  }
  return listedModel(state, state.model);
}

export interface OmpDraftReadiness {
  ready: boolean;
  needsModel: boolean;
}

// A draft can start only after a successful full catalog read (models and
// roles) and with an effective default, model or role available. Manual
// choices never substitute for a rejected or unavailable catalog.
export function ompDraftReadiness(harness: string | null, state: SessionControlState | undefined,
  choices: SessionLaunchChoices | undefined, loading: boolean, catalogFailed: boolean): OmpDraftReadiness {
  if (harness !== 'omp' || !state) return {ready: false, needsModel: false};
  const available = ompDraftChoiceAvailable(state, choices);
  const needsModel = !available;
  const ready = state.harness === 'omp' && !loading && !catalogFailed &&
    !state.modelUnavailable && !state.rolesUnavailable && !state.modelPending && available;
  return {ready, needsModel};
}
