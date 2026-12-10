import {preferencesRequests, type PreferencesApi} from './preferences';
import {projectToolsRequests, type ProjectToolsApi} from './projectTools';
import {sessionControlsRequests, type SessionControlsApi} from './sessionControls';
import {updatesRequests, type UpdatesApi} from './updates';
import {usageRequests, type UsageApi} from './usage';
import {voiceRequests, type VoiceApi} from './voice';
import type {Request} from './ipc';

export type FeatureApi = PreferencesApi & ProjectToolsApi & SessionControlsApi & UpdatesApi & UsageApi & VoiceApi;

export const features = {
  ...preferencesRequests, ...sessionControlsRequests, ...updatesRequests, ...usageRequests, ...voiceRequests,
  ...projectToolsRequests,
} satisfies {[K in keyof FeatureApi]: Request<Parameters<FeatureApi[K]>>};
