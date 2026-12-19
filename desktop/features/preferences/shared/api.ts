export type {BusySendMode, ComposerGlowSettings, PreferencesProject} from './preferences';

export function splitSelectors(value: string) {
  return value.split(/[\n,]/).map(item => item.trim()).filter(Boolean);
}
