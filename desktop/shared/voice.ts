import {parseSessionId, type Request} from './ipc';

const phases = ['connecting', 'listening', 'working', 'speaking', 'muted', 'error', 'stopping', 'ended'] as const;
export type VoicePhase = typeof phases[number];

export interface VoiceTurn {
  role: 'user' | 'assistant';
  turn: string;
  text: string;
  isFinal: boolean;
}

export interface VoiceStatus {
  phase: VoicePhase;
  voice: string | null;
  muted: boolean;
  mutePending: boolean;
  input: number;
  output: number;
  started: boolean;
  turns: VoiceTurn[];
  error: string | null;
}

export interface VoiceApi {
  voiceAvailable(session: string): Promise<boolean>;
  voiceStart(session: string, token: string): Promise<void>;
  voiceStatus(session: string, token: string): Promise<VoiceStatus | null>;
  voiceMute(session: string, token: string, muted: boolean): Promise<void>;
  voiceStop(session: string, token: string): Promise<VoiceStatus | null>;
}

function request<Args extends unknown[]>(method: keyof VoiceApi, count: number,
  parse: (args: readonly unknown[]) => Args): Request<Args> {
  return {
    channel: `omgui:${method}`,
    parse(args) {
      if (args.length !== count) throw new TypeError(`${method} expects ${count} arguments`);
      return parse(args);
    },
  };
}

function scope([session, token]: readonly unknown[]): [session: string, token: string] {
  if (typeof token !== 'string' || token.length !== 32 || /[^0-9a-f]/.test(token)) {
    throw new TypeError('Invalid live voice token');
  }
  return [parseSessionId(session), token];
}

export const voiceRequests = {
  voiceAvailable: request<[string]>('voiceAvailable', 1, ([session]) => [parseSessionId(session)]),
  voiceStart: request('voiceStart', 2, scope),
  voiceStatus: request('voiceStatus', 2, scope),
  voiceMute: request<[string, string, boolean]>('voiceMute', 3, args => {
    const muted = args[2];
    if (typeof muted !== 'boolean') throw new TypeError('Invalid live voice mute state');
    return [...scope(args), muted];
  }),
  voiceStop: request('voiceStop', 2, scope),
};

function isStatus(value: unknown): value is VoiceStatus {
  if (!value || typeof value !== 'object') return false;
  const {phase, voice, muted, mutePending, input, output, started, turns, error} = value as Record<string, unknown>;
  return phases.some(item => item === phase) && (voice === null || typeof voice === 'string') &&
    typeof muted === 'boolean' && typeof mutePending === 'boolean' && isLevel(input) && isLevel(output) &&
    typeof started === 'boolean' && (error === null || typeof error === 'string') && Array.isArray(turns) && turns.every(isTurn);
}

function isLevel(level: unknown): level is number {
  return typeof level === 'number' && level >= 0 && level <= 1;
}

function isTurn(value: unknown): value is VoiceTurn {
  if (!value || typeof value !== 'object') return false;
  const {role, turn, text, isFinal} = value as Record<string, unknown>;
  return (role === 'user' || role === 'assistant') && typeof turn === 'string' &&
    /^(?:0|[1-9]\d{0,19})$/.test(turn) && typeof text === 'string' && typeof isFinal === 'boolean';
}

export function parseVoiceStatus(raw: string | null | undefined): VoiceStatus | null {
  if (raw == null) return null;
  const value: unknown = JSON.parse(raw);
  if (!isStatus(value)) throw new TypeError('Invalid live voice status');
  return value;
}
