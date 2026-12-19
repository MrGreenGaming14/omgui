import {jamNotices} from '../../jam/shared/api';
import {isNodeId} from '../../../app/shared/ipc';
import {parseSessionId} from '../../../app/shared/sessionId';
import type {
  OutputRef, PendingDecision, SentImage, SentFile, ActivityPreview, MessageActivity,
} from '../../../app/shared/api';
import {MAX_PROMPT_FILE_COUNT, validatePromptFileName, MAX_PROMPT_FILE_BYTES} from '../../../app/shared/attachments';
import {parseStream} from '../../../app/shared/validation';

export interface TranscriptActivity extends MessageActivity {
  fullOutput?: OutputRef;
}

interface ComposerActivity {
  kind: 'thinking' | 'tool' | 'retry';
  detail?: string;
}

interface TranscriptTodo {
  id: string;
  text: string;
  state: 'pending' | 'in_progress' | 'done' | 'blocked' | 'cancelled';
  phase?: string;
}

export interface ComposerCommand {
  name: string;
  description?: string;
  aliases?: readonly string[];
}

export interface Transcript {
  stream?: string;
  cwd?: string;
  branch?: string;
  mode?: string;
  model?: string;
  messages: { id: string; role: string; text: string; images?: SentImage[]; files?: SentFile[]; activity?: TranscriptActivity }[];
  status: string;
  working: boolean;
  activeTurn?: string;
  disconnect?: string;
  composerActivity?: ComposerActivity;
  commands?: readonly ComposerCommand[];
  todos?: TranscriptTodo[];
  decisions: PendingDecision[];
}

export function parseSentImageKey(value: unknown): string {
  if (typeof value !== 'string' || value.length !== 25 || !/^[A-Za-z0-9]{24}[1-8]$/.test(value)) {
    throw new TypeError('Invalid sent image key');
  }
  return value;
}

export function parseFullOutputId(value: unknown): [sessionId: string, callId: string] {
  if (typeof value !== 'string' || value.length > 149) throw new TypeError('Invalid full output reference');
  const colon = value.indexOf(':');
  if (colon < 1 || !isNodeId(value.slice(colon + 1))) throw new TypeError('Invalid full output reference');
  return [parseSessionId(value.slice(0, colon)), value];
}

export function parseFullOutputRef(value: unknown): OutputRef {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) throw new TypeError('Invalid full output reference');
  const {callId, status} = value as Record<string, unknown>;
  if (status === 'unavailable' && callId === undefined) return {status};
  if (status === undefined) return {callId: parseFullOutputId(callId)[1]};
  throw new TypeError('Invalid full output reference');
}

function parsePendingDecision(value: unknown, index: number): PendingDecision {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError(`Invalid pending decision at index ${index}`);
  }
  const { id, kind, title, body, options, multi, fields, target, sessionScope, status, reason } = value as Record<string, unknown>;
  if (!isNodeId(id) || typeof kind !== 'string' || typeof title !== 'string' ||
      typeof body !== 'string' || !Array.isArray(options) || typeof multi !== 'boolean' ||
      (fields !== null && typeof fields !== 'string') ||
      (target !== undefined && target !== null && typeof target !== 'string') ||
      (sessionScope !== undefined && sessionScope !== null && typeof sessionScope !== 'string') ||
      (status !== undefined && status !== 'waiting' && status !== 'cancelled') ||
      (reason !== undefined && reason !== null && typeof reason !== 'string')) {
    throw new TypeError(`Invalid pending decision at index ${index}`);
  }
  return {
    id, kind, title, body, multi, fields,
    target: typeof target === 'string' ? target : null,
    sessionScope: typeof sessionScope === 'string' ? sessionScope : null,
    status: status === 'cancelled' ? 'cancelled' : 'waiting',
    reason: typeof reason === 'string' ? reason : null,
    options: options.map((option: unknown) => {
      if (typeof option !== 'object' || option === null || Array.isArray(option) ||
          !('value' in option) || typeof option.value !== 'string' ||
          !('label' in option) || typeof option.label !== 'string') {
        throw new TypeError(`Invalid option for pending decision at index ${index}`);
      }
      return { value: option.value, label: option.label };
    }),
  };
}

function parseSentImages(value: unknown): SentImage[] {
  if (!Array.isArray(value)) throw new TypeError('Invalid transcript images');
  return value.map((image: unknown) => {
    if (typeof image !== 'object' || image === null || Array.isArray(image)) {
      throw new TypeError('Invalid transcript image');
    }
    const { key, label } = image as Record<string, unknown>;
    if (typeof label !== 'string' || !/^Image [0-9]{1,10}$/.test(label)) {
      throw new TypeError('Invalid transcript image label');
    }
    return { key: key === null ? null : parseSentImageKey(key), label };
  });
}

function parseSentFiles(value: unknown): SentFile[] {
  if (!Array.isArray(value) || value.length > MAX_PROMPT_FILE_COUNT) {
    throw new TypeError('Invalid transcript files');
  }
  return value.map((file: unknown) => {
    if (typeof file !== 'object' || file === null || Array.isArray(file)) {
      throw new TypeError('Invalid transcript file');
    }
    const { name, kind, bytes } = file as Record<string, unknown>;
    if (typeof name !== 'string' || validatePromptFileName(name) !== undefined ||
        typeof kind !== 'string' || !kind || kind.length > 128 ||
        typeof bytes !== 'number' || !Number.isSafeInteger(bytes) || bytes < 0 || bytes > MAX_PROMPT_FILE_BYTES) {
      throw new TypeError('Invalid transcript file');
    }
    return { name, kind, bytes };
  });
}

function parseTranscriptActivityPreview(value: unknown): ActivityPreview {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError('Invalid transcript activity preview');
  }
  const {kind, input, output, path, startedAt} = value as Record<string, unknown>;
  if ((kind !== 'command' && kind !== 'edit' && kind !== 'write') ||
      typeof input !== 'string' || typeof output !== 'string' ||
      (path !== undefined && typeof path !== 'string') ||
      (startedAt !== undefined && (typeof startedAt !== 'number' || !Number.isSafeInteger(startedAt) || startedAt < 0))) {
    throw new TypeError('Invalid transcript activity preview');
  }
  return {kind, input, output, ...(path === undefined ? {} : {path}), ...(startedAt === undefined ? {} : {startedAt})};
}

function parseTranscriptActivity(value: unknown): TranscriptActivity {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError('Invalid transcript activity');
  }
  const {kind, label, status, durationMs, preview, fullOutput} = value as Record<string, unknown>;
  if ((kind !== 'file' && kind !== 'search' && kind !== 'command' && kind !== 'agent' && kind !== 'tool' && kind !== 'thought') ||
      typeof label !== 'string' ||
      (status !== null && status !== 'pending' && status !== 'awaiting-approval' && status !== 'running' &&
        status !== 'streaming' && status !== 'done' && status !== 'error' && status !== 'denied' && status !== 'cancelled') ||
      (durationMs !== null && (typeof durationMs !== 'number' || !Number.isSafeInteger(durationMs) || durationMs < 0))) {
    throw new TypeError('Invalid transcript activity');
  }
  return {kind, label, status, durationMs,
    ...(preview === undefined ? {} : {preview: parseTranscriptActivityPreview(preview)}),
    ...(fullOutput === undefined ? {} : {fullOutput: parseFullOutputRef(fullOutput)}),
  };
}

function parseTranscriptTodos(value: unknown): NonNullable<Transcript['todos']> {
  if (!Array.isArray(value)) throw new TypeError('Invalid transcript todos');
  return value.map((todo: unknown) => {
    if (typeof todo !== 'object' || todo === null || Array.isArray(todo)) {
      throw new TypeError('Invalid transcript todo');
    }
    const {id, text, state, phase} = todo as Record<string, unknown>;
    if (typeof id !== 'string' || typeof text !== 'string' ||
        (state !== 'pending' && state !== 'in_progress' && state !== 'done' && state !== 'blocked' && state !== 'cancelled') ||
        (phase !== undefined && typeof phase !== 'string')) {
      throw new TypeError('Invalid transcript todo');
    }
    return {id, text, state, ...(phase === undefined ? {} : {phase})};
  });
}

function parseComposerCommands(value: unknown): readonly ComposerCommand[] {
  if (!Array.isArray(value)) throw new TypeError('Invalid transcript commands');
  return value.map((command: unknown) => {
    if (typeof command !== 'object' || command === null || Array.isArray(command)) {
      throw new TypeError('Invalid transcript command');
    }
    const {name, description, aliases} = command as Record<string, unknown>;
    if (typeof name !== 'string' || (description !== undefined && typeof description !== 'string') ||
        (aliases !== undefined && (!Array.isArray(aliases) || !aliases.every(alias => typeof alias === 'string')))) {
      throw new TypeError('Invalid transcript command');
    }
    return {name, ...(description === undefined ? {} : {description}), ...(aliases === undefined ? {} : {aliases})};
  });
}

export function parseTranscriptMessages(messages: unknown): Transcript['messages'] {
  if (!Array.isArray(messages)) throw new TypeError('Invalid transcript messages');
  return messages.map((message: unknown, index) => {
    if (typeof message !== 'object' || message === null || Array.isArray(message)) {
      throw new TypeError(`Invalid transcript message at index ${index}`);
    }
    const { id, role, text, images, files, activity } = message as Record<string, unknown>;
    if (typeof id !== 'string' || typeof role !== 'string' || typeof text !== 'string') {
      throw new TypeError(`Invalid transcript message at index ${index}`);
    }
    const projected: Transcript['messages'][number] = {id, role, text};
    if (images !== undefined) projected.images = parseSentImages(images);
    if (files !== undefined) projected.files = parseSentFiles(files);
    if (activity !== undefined) projected.activity = parseTranscriptActivity(activity);
    return projected;
  });
}

export function parseTranscript(json: string): Transcript {
  const transcript: unknown = JSON.parse(json);
  if (typeof transcript !== 'object' || transcript === null || Array.isArray(transcript)) {
    throw new TypeError('Invalid transcript');
  }
  const { messages, status, working, decisions, cwd, mode, model, activeTurn, composerActivity, disconnect, commands, todos, stream } = transcript as Record<string, unknown>;
  if (!Array.isArray(messages) || typeof status !== 'string' || typeof working !== 'boolean' || !Array.isArray(decisions)) {
    throw new TypeError('Invalid transcript');
  }
  if (activeTurn !== undefined && !isNodeId(activeTurn)) throw new TypeError('Invalid transcript active turn ID');
  if (disconnect !== undefined && (typeof disconnect !== 'string' || !disconnect.trim())) {
    throw new TypeError('Invalid session disconnect reason');
  }
  let activity: Transcript['composerActivity'];
  if (composerActivity !== undefined) {
    if (typeof composerActivity !== 'object' || composerActivity === null || Array.isArray(composerActivity)) {
      throw new TypeError('Invalid composer activity');
    }
    const {kind, detail} = composerActivity as Record<string, unknown>;
    if ((kind !== 'thinking' && kind !== 'tool' && kind !== 'retry') ||
        (detail !== undefined && typeof detail !== 'string')) {
      throw new TypeError('Invalid composer activity');
    }
    activity = {kind, detail};
  }

  return {
    ...(stream !== undefined && {stream: parseStream(stream)}),
    ...(typeof cwd === 'string' && cwd ? {cwd} : {}),
    ...(typeof mode === 'string' && mode ? {mode} : {}),
    ...(typeof model === 'string' && model ? {model} : {}),
    messages: parseTranscriptMessages(messages),
    status,
    working,
    ...(activeTurn !== undefined && {activeTurn}),
    ...(disconnect !== undefined && {disconnect}),
    ...(activity && {composerActivity: activity}),
    ...(commands !== undefined && {commands: parseComposerCommands(commands)}),
    ...(todos !== undefined && {todos: parseTranscriptTodos(todos)}),
    decisions: decisions.map(parsePendingDecision),
  };
}

export interface TranscriptApi {
  transcript(id: string): Promise<Transcript>;
}

export interface TranscriptRead {
  id: string | null;
  data?: Transcript;
  error?: string;
  startedAt?: number;
  revalidating?: true;
  streamingId?: string;
}

type Messages = Transcript['messages'];
const notices: Record<string, (text: string) => string> = {irc: () => 'IRC message', ...jamNotices};

export function noticeLabel(role: string, text: string) {
  return isNotice(role) ? notices[role](text) : undefined;
}

function isActivity({role}: Messages[number]) {
  return role === 'tool' || role === 'reasoning';
}

export function activityPageStart(messages: Messages, first: number) {
  if (first && isActivity(messages[first])) {
    while (first && isActivity(messages[first - 1])) first--;
  }
  return first;
}

export function isNotice(role: string) {
  return Object.hasOwn(notices, role);
}

export function isLatestNotice(messages: Messages, index: number) {
  return index === messages.length - 1 && isNotice(messages[index].role);
}

export function latestToolIndex(messages: Messages) {
  for (let i = messages.length - 1; i >= 0; i--) {
    const {role} = messages[i];
    if (role === 'tool') return i;
    if (role !== 'reasoning' && role !== 'queued' && role !== 'sending') break;
  }
  return -1;
}

export function activityHistory(messages: Messages, start: number, latest: number) {
  let end = start;
  let tools = 0;
  let failed = 0;
  while (end < messages.length && end !== latest && isActivity(messages[end])) {
    if (messages[end].role === 'tool') tools++;
    if (messages[end].activity?.status === 'error') failed++;
    end++;
  }
  if (end - start < 2) return;
  const thoughts = end - start - tools;
  const label = [
    tools && `${tools} tool call${tools === 1 ? '' : 's'}`,
    thoughts && `${thoughts} thought${thoughts === 1 ? '' : 's'}`,
    failed && `${failed} failed`,
  ].filter(Boolean).join(' · ');
  return {end, label};
}
