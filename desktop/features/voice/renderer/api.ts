import type {VoiceTurn} from '../shared/api';

export {useVoiceHistory} from './LiveVoice';
export {voiceAnchors} from './liveVoiceTranscript';

export interface VoiceBlock {
  token: string;
  after: string | undefined;
  turns: readonly VoiceTurn[];
  ended: boolean;
}
