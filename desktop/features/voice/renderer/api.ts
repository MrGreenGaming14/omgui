import type {VoiceTurn} from '../shared/api';

export interface VoiceBlock {
  token: string;
  after: string | undefined;
  turns: readonly VoiceTurn[];
  ended: boolean;
}
