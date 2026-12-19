import type {ComposerGlowSettings} from '../../preferences/shared/api';

export {useConversationStatus, useOutgoing} from './composerContext';
export {imageColor, imageTokens} from './promptDraft';

export type SessionActionResult = true | string;

export type Spectrum = {level: number; low: number; mid: number; high: number};
export interface VoiceSignal {
  sample(source: ComposerGlowSettings['source']): Spectrum;
}
