import type {SessionLaunchChoices} from '../shared/sessionControls';

// omp's RPC exits before returning structured model data in this case. Other
// catalog failures (and other adapters' deferred catalogs) don't prove that a
// launch will fail. A selected folder can also have its own model settings.
export function missingOmpDefault(harness: string | null, catalogError?: string | null) {
  return harness === 'omp' && /\bno default model selected\b/i.test(catalogError ?? '');
}

export function isOmpModelId(model: string) {
  const slash = model.indexOf('/');
  return slash > 0 && slash < model.length - 1;
}

export function hasOmpModelChoice(choices?: SessionLaunchChoices) {
  return Boolean(choices?.role || (choices?.model && isOmpModelId(choices.model)));
}
