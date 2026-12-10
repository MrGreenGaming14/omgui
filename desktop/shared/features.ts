import {preferencesRequests, type PreferencesApi} from './preferences';
import {sessionControlsRequests, type SessionControlsApi} from './sessionControls';
import {updatesRequests, type UpdatesApi} from './updates';
import {usageRequests, type UsageApi} from './usage';
import {voiceRequests, type VoiceApi} from './voice';
import type {Request} from './ipc';

export type FeatureApi = PreferencesApi & SessionControlsApi & UpdatesApi & UsageApi & VoiceApi;

export const features = {
  ...preferencesRequests, ...sessionControlsRequests, ...updatesRequests, ...usageRequests, ...voiceRequests,
} satisfies {[K in keyof FeatureApi]: Request<Parameters<FeatureApi[K]>>};
