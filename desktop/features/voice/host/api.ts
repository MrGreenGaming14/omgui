export interface VoiceNative {
  voiceAvailable(dataDir: string, session: string): Promise<boolean>;
  voiceStart(dataDir: string, session: string, token: string, sdpOffer?: string): Promise<void>;
  voiceStatus(dataDir: string, session: string, token: string): Promise<string | null | undefined>;
  voiceMute(dataDir: string, session: string, token: string, muted: boolean): Promise<void>;
  voiceStop(dataDir: string, session: string, token: string): Promise<string | null | undefined>;
}
