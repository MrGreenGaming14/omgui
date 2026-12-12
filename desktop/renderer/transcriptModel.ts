import type {Transcript, TranscriptDelta} from '../shared/api';
import {utf8Length} from '../shared/validation';
import type {SessionInvalidation} from './sessionChanges';

function sameCommands(before: Transcript['commands'], after: Transcript['commands']) {
  if (before === after) return true;
  if (!before || !after || before.length !== after.length) return false;
  return before.every(({name, description, aliases}, i) => {
    const other = after[i];
    return name === other.name && description === other.description && (aliases === other.aliases
      || (aliases !== undefined && other.aliases !== undefined && aliases.length === other.aliases.length
        && aliases.every((alias, j) => alias === other.aliases![j])));
  });
}

export function sameTranscript(previous: Transcript, next: Transcript) {
  const before = previous.todos;
  const after = next.todos;
  return previous.cwd === next.cwd && previous.branch === next.branch && previous.mode === next.mode && previous.working === next.working && previous.status === next.status
    && previous.activeTurn === next.activeTurn && previous.disconnect === next.disconnect
    && previous.model === next.model
    && sameCommands(previous.commands, next.commands)
    && (before?.length ?? 0) === (after?.length ?? 0)
    && (!before?.length || before.every(({id, text, state, phase}, index) => {
      const other = after![index];
      return id === other.id && text === other.text && state === other.state && phase === other.phase;
    }))
    && previous.composerActivity?.kind === next.composerActivity?.kind
    && previous.composerActivity?.detail === next.composerActivity?.detail
    && previous.messages.length === next.messages.length
    && previous.messages.every((message, index) => {
      const other = next.messages[index];
      const a = message.activity;
      const b = other.activity;
      return message.id === other.id && message.role === other.role && message.text === other.text
        && a?.kind === b?.kind && a?.label === b?.label && a?.status === b?.status && a?.durationMs === b?.durationMs
        && (a?.fullOutput !== undefined && 'callId' in a.fullOutput ? a.fullOutput.callId : undefined)
          === (b?.fullOutput !== undefined && 'callId' in b.fullOutput ? b.fullOutput.callId : undefined)
        && (a?.fullOutput === undefined) === (b?.fullOutput === undefined)
        && a?.preview?.kind === b?.preview?.kind && a?.preview?.input === b?.preview?.input
        && a?.preview?.path === b?.preview?.path
        && a?.preview?.output === b?.preview?.output && a?.preview?.startedAt === b?.preview?.startedAt
        && message.images?.length === other.images?.length
        && (!message.images || message.images.every((image, i) =>
          image.key === other.images![i].key && image.label === other.images![i].label))
        && message.files?.length === other.files?.length
        && (!message.files || message.files.every((file, i) => {
          const next = other.files![i];
          return file.name === next.name && file.kind === next.kind && file.bytes === next.bytes;
        }));
    })
    && previous.decisions.length === next.decisions.length
    && (!previous.decisions.length || JSON.stringify(previous.decisions) === JSON.stringify(next.decisions));
}

type Messages = Transcript['messages'];

function isActivity({role}: Messages[number]) {
  return role === 'tool' || role === 'reasoning';
}

// A page boundary must never split one disclosure into two histories.
export function activityPageStart(messages: Messages, first: number) {
  if (first && isActivity(messages[first])) {
    while (first && isActivity(messages[first - 1])) first--;
  }
  return first;
}

// IRC messages and Jam notices are status updates, not conversation turns.
export function isNotice(role: string) {
  return role === 'irc' || role === 'jam';
}

// Unlike tool previews, notices fold even for pending input or reasoning.
export function isLatestNotice(messages: Messages, index: number) {
  return index === messages.length - 1 && isNotice(messages[index].role);
}

// Jam notices start with a fixed lead-in; the header summarizes it.
export function jamNoticeLabel(text: string) {
  if (text.startsWith('Jam board pings:')) {
    let count = 0;
    for (const line of text.split('\n')) if (line.startsWith('- ')) count++;
    return `Jam board · ${count} ${count === 1 ? 'ping' : 'pings'}`;
  }
  return text.startsWith('Jam incident ') ? 'Jam incident' : 'Jam notice';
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
  // A single activity already has its own disclosure.
  if (end - start < 2) return;
  const thoughts = end - start - tools;
  const label = [
    tools && `${tools} tool call${tools === 1 ? '' : 's'}`,
    thoughts && `${thoughts} thought${thoughts === 1 ? '' : 's'}`,
    failed && `${failed} failed`,
  ].filter(Boolean).join(' · ');
  return {end, label};
}

export interface TranscriptStore {
  subscribe(listener: () => void): () => void;
  getSnapshot(): TranscriptRead;
  getLayoutSnapshot(): TranscriptRead;
  getOutputRate(): number | undefined;
  getCached(id: string | null, revision: number): TranscriptRead | undefined;
  refresh(): void;
  select(id: string | null, revision: number, sending: boolean): void;
  invalidate(changes: SessionInvalidation): void;
}

export interface TranscriptRead {
  id: string | null;
  data?: Transcript;
  error?: string;
  revision?: number;
  startedAt?: number;
  revalidating?: true;
  streamingId?: string;
}

type Turn = {key: string | undefined; at: number};
type CachedTranscript = {read?: TranscriptRead; checkedAt: number; turn?: Turn; cost: number};
type SnapshotLoad = {early?: TranscriptDelta[]};
type ActiveStream = {
  token: string;
  next: number;
  insert: number;
  rows: Record<TranscriptDelta['role'], Map<string, number>>;
  assistant?: string;
  output?: {since: number; last: number; bytes: number; rate?: number};
  appends?: Map<number, string>;
  frame?: number;
};
type ActiveTranscript = {
  id: string;
  revision: number;
  sending: boolean;
  read: TranscriptRead;
  checkedAt: number;
  turn?: Turn;
  dirty: boolean;
  generation: number;
  pending: boolean;
  running: boolean;
  loading?: SnapshotLoad;
  stream?: ActiveStream;
  superseded?: string;
  timer?: ReturnType<typeof setTimeout>;
};

const emptyRead: TranscriptRead = {id: null};
const cacheAgeMs = 2 * 60_000;
const cacheLimit = 6;
const cacheBudget = 2_000_000;
const transcriptCoalesceMs = 100;
const streamingThought = {kind: 'thought', label: 'Thinking…', status: 'streaming', durationMs: null} as const;
const thinkingActivity = {kind: 'thinking'} as const;

function startStream(token: string, messages: Messages): ActiveStream {
  const rows = {assistant: new Map<string, number>(), reasoning: new Map<string, number>()};
  let insert = messages.length;
  while (insert && messages[insert - 1].role === 'queued') insert--;
  return {token, next: 0, insert, rows};
}

const outputIdleMs = 2000;

// Live appends carry text, not provider counts. Use the project's four UTF-8
// bytes per token estimate, measuring only the intervals between deliveries.
function recordOutput(stream: ActiveStream, bytes: number, at: number) {
  const sample = stream.output;
  if (!sample || at - sample.last >= outputIdleMs) {
    stream.output = {since: at, last: at, bytes: 0};
    return;
  }
  sample.last = at;
  sample.bytes += bytes;
  const ms = at - sample.since;
  if (ms < 500) return;

  // Smooth batched arrivals without retaining a history of individual deltas.
  const rate = sample.bytes / 4 * 1000 / ms;
  sample.rate = sample.rate === undefined ? rate : (sample.rate + rate) / 2;
  sample.bytes = 0;
  sample.since = at;
}

function withMessages(data: Transcript, messages: Messages | undefined, thinking: boolean) {
  if (!messages) return data;
  return thinking && !data.composerActivity
    ? {...data, messages, composerActivity: thinkingActivity}
    : {...data, messages};
}

function flushAppends(data: Transcript, stream: ActiveStream, messages?: Messages, thinking = false) {
  if (stream.appends) {
    messages ??= data.messages.slice();
    for (const [index, append] of stream.appends) {
      const row = messages[index];
      const text = row.text + append;
      if (row.role === 'reasoning') {
        messages[index] = {...row, text, activity: streamingThought};
        thinking = true;
      } else {
        messages[index] = {...row, text};
      }
    }
    stream.appends = undefined;
  }
  return withMessages(data, messages, thinking);
}

function appendDeltas(id: string, data: Transcript, stream: ActiveStream, deltas: readonly TranscriptDelta[], defer: boolean, at: number) {
  // Check the entire batch before changing either the text or the cursor.
  let next = stream.next;
  for (const delta of deltas) {
    if (delta.session !== id || delta.stream !== stream.token) continue;
    if (delta.from !== next || delta.to <= next) return undefined;
    next = delta.to;
  }
  stream.next = next;

  let messages: Messages | undefined;
  let thinking = false;
  let bytes = 0;
  for (const {session, stream: token, id: rowId, role, text} of deltas) {
    if (session !== id || token !== stream.token || !text) continue;
    stream.assistant = role === 'assistant' ? rowId : undefined;
    bytes += utf8Length(text);
    const rows = stream.rows[role];
    // Only look up a row on its first append after a snapshot. Live rows
    // normally sit at the tail, even in a transcript with years of history.
    let index = rows.get(rowId);
    if (index === undefined) {
      for (let i = data.messages.length - 1; i >= 0; i--) {
        const row = data.messages[i];
        if (row.id !== rowId || row.role !== role) continue;
        rows.set(rowId, i);
        index = i;
        break;
      }
    }
    if (index !== undefined) {
      const appends = stream.appends ??= new Map();
      appends.set(index, (appends.get(index) ?? '') + text);
    } else {
      const row: Messages[number] = {id: rowId, role, text};
      if (role === 'reasoning') {
        row.activity = streamingThought;
        thinking = true;
      }
      // New rows are always at the journal tail, before the queued suffix.
      (messages ??= data.messages.slice()).splice(stream.insert, 0, row);
      rows.set(rowId, stream.insert++);
    }
  }
  if (bytes) recordOutput(stream, bytes, at);
  return defer ? withMessages(data, messages, thinking) : flushAppends(data, stream, messages, thinking);
}

// The active transcript can be arbitrarily large. Do not retain it on switch
// if its text and entries would overwhelm the inactive cache.
function transcriptCacheCost(data: Transcript) {
  let cost = (data.cwd?.length ?? 0) + (data.branch?.length ?? 0) + (data.mode?.length ?? 0)
    + data.status.length + (data.disconnect?.length ?? 0) + (data.composerActivity?.detail?.length ?? 0);
  for (const {id, role, text, activity, images, files} of data.messages) {
    cost += 128 + id.length + role.length + text.length + (activity?.label.length ?? 0)
      + (activity?.preview?.input.length ?? 0) + (activity?.preview?.output.length ?? 0)
      + (activity?.preview?.path?.length ?? 0);
    if (images) for (const image of images) cost += 32 + image.label.length + (image.key?.length ?? 0);
    if (files) for (const file of files) cost += 32 + file.name.length + file.kind.length;
    if (cost > cacheBudget) return cost;
  }
  for (const decision of data.decisions) {
    cost += 128 + decision.id.length + decision.title.length + decision.body.length + (decision.fields?.length ?? 0);
    for (const option of decision.options) cost += 32 + option.value.length + option.label.length;
  }
  for (const todo of data.todos ?? []) cost += 64 + todo.id.length + todo.text.length + (todo.phase?.length ?? 0);
  for (const command of data.commands ?? []) {
    cost += 64 + command.name.length + (command.description?.length ?? 0);
    for (const alias of command.aliases ?? []) cost += 16 + alias.length;
  }
  return cost;
}

function turnKey(data: Transcript) {
  if (data.activeTurn !== undefined) return data.activeTurn;
  for (let index = data.messages.length - 1; index >= 0; index--) {
    const message = data.messages[index];
    if (message.role === 'user') return message.id;
  }
}

type AnimationFrames = Pick<typeof globalThis, 'requestAnimationFrame' | 'cancelAnimationFrame'>;

export function createTranscriptStore(load: (id: string) => Promise<Transcript>, now = () => performance.now(), frames: AnimationFrames = globalThis) {
  const listeners = new Set<() => void>();
  const cache = new Map<string, CachedTranscript>();
  let cacheCost = 0;
  let selected: ActiveTranscript | undefined;
  let snapshot = emptyRead;
  let layout = emptyRead;

  function publish(read: TranscriptRead, textOnly = false) {
    if (read === snapshot) return;
    snapshot = read;
    // The composer, voice anchors and decisions need row insertions and status
    // changes, but not edits to the text of a row already on screen.
    if (!textOnly) layout = read;
    for (const listener of listeners) listener();
  }

  function dropCached(id: string) {
    const entry = cache.get(id);
    if (entry) {
      cacheCost -= entry.cost;
      cache.delete(id);
    }
    return entry;
  }

  function remember(entry: ActiveTranscript) {
    const read = !entry.dirty && entry.read.data && now() - entry.checkedAt < cacheAgeMs ? entry.read : undefined;
    const cost = read?.data ? transcriptCacheCost(read.data) : 0;
    const stored = cost <= cacheBudget ? read : undefined;
    if (!stored && !entry.turn) return;
    cache.set(entry.id, {read: stored, checkedAt: entry.checkedAt, turn: entry.turn, cost: stored ? cost : 0});
    if (stored) cacheCost += cost;
    while (cache.size > cacheLimit || cacheCost > cacheBudget) dropCached(cache.keys().next().value!);
  }

  function getCached(id: string | null, revision: number) {
    if (id === null) return emptyRead;
    const entry = cache.get(id);
    return entry?.read?.revision === revision && now() - entry.checkedAt < cacheAgeMs ? entry.read : undefined;
  }

  function stopStream(entry: ActiveTranscript, keepAppends: boolean) {
    const stream = entry.stream;
    if (!stream) return;
    if (stream.frame !== undefined) frames.cancelAnimationFrame(stream.frame);
    if (keepAppends && stream.appends) entry.read = {...entry.read, data: flushAppends(entry.read.data!, stream)};
    entry.stream = undefined;
  }

  function receiveDeltas(entry: ActiveTranscript, deltas: readonly TranscriptDelta[] | undefined) {
    if (!deltas) return false;
    const {loading, stream} = entry;
    let latest: TranscriptDelta | undefined;
    for (const delta of deltas) {
      if (delta.session !== entry.id) continue;
      latest = delta;
      if (loading && !entry.pending && entry.timer === undefined && entry.superseded !== delta.stream) {
        if (loading.early && loading.early.length >= 512) {
          queueRead(entry);
          return true;
        }
        (loading.early ??= []).push(delta);
      }
    }
    if (!latest) return false;
    if (entry.superseded === latest.stream) return true;
    if (loading && entry.timer === undefined) {
      // A revalidation may still be showing an inactive cached read. Do not
      // remember it on another switch once a push has advanced the session.
      entry.dirty = true;
      return true;
    }
    if (!stream || stream.token !== latest.stream) {
      queueRead(entry);
      return true;
    }

    const previous = entry.read.data!;
    const at = now();
    const data = appendDeltas(entry.id, previous, stream, deltas, true, at);
    if (!data) {
      queueRead(entry);
      return true;
    }
    // Watch notifications are ordered. Older tokens cannot follow this one.
    entry.superseded = undefined;
    entry.checkedAt = at;
    if (stream.appends && stream.frame === undefined) {
      stream.frame = frames.requestAnimationFrame(() => {
        if (entry !== selected || stream !== entry.stream) return;
        stream.frame = undefined;
        const before = entry.read.data!;
        const data = flushAppends(before, stream);
        entry.read = {...entry.read, data, streamingId: stream.assistant};
        publish(entry.read, data.composerActivity === before.composerActivity);
      });
    }
    if (data !== previous) {
      entry.read = {...entry.read, data, streamingId: stream.assistant};
      publish(entry.read);
    }
    return true;
  }

  // A late push from the previous read is harmless. Older unknown tokens
  // use gap recovery rather than retaining every token for the entire session.
  function retireStream(entry: ActiveTranscript, token: string | undefined) {
    if (token !== undefined) entry.superseded = token;
  }

  async function drain(entry: ActiveTranscript) {
    entry.running = true;
    while (entry === selected && entry.pending) {
      entry.pending = false;
      const {generation, revision} = entry;
      const loading: SnapshotLoad = entry.loading = {};
      try {
        const data = await load(entry.id);
        entry.loading = undefined;
        if (entry !== selected) continue;
        if (generation !== entry.generation) {
          retireStream(entry, data.stream);
          continue;
        }
        const previous = entry.read;
        const before = previous.data;
        let next = data;
        if (before && sameTranscript(before, data)) {
          next = before.stream === data.stream ? before : {...before, stream: data.stream};
        }
        if (before?.stream !== data.stream) retireStream(entry, before?.stream);
        if (data.stream !== undefined) {
          if (entry.timer !== undefined) queueRead(entry);
          if (!entry.pending) {
            const stream = startStream(data.stream, next.messages);
            const early = loading.early;
            // After observing this token, a different token is necessarily
            // newer. Otherwise unmatched pushes may predate the snapshot.
            const superseded = early && early.at(-1)!.stream !== stream.token && early.some(delta => delta.stream === stream.token);
            const reconciled = superseded ? undefined : early ? appendDeltas(entry.id, next, stream, early, false, now()) : next;
            if (reconciled) {
              entry.stream = stream;
              if (stream.next) entry.superseded = undefined;
              next = reconciled;
            } else {
              queueRead(entry);
            }
          }
        }
        if (data.working) {
          const key = turnKey(data);
          if (!entry.turn || entry.turn.key !== key) entry.turn = {key, at: now()};
        } else {
          entry.turn = undefined;
        }
        entry.checkedAt = now();
        entry.dirty = entry.pending || entry.timer !== undefined;
        if (next !== before || previous.error || previous.revalidating || previous.revision !== revision || previous.startedAt !== entry.turn?.at) {
          entry.read = {id: entry.id, data: next, revision, startedAt: entry.turn?.at, streamingId: entry.stream?.assistant};
          publish(entry.read);
        }
      } catch (error) {
        entry.loading = undefined;
        if (entry !== selected || generation !== entry.generation) continue;
        entry.dirty = true;
        const message = error instanceof Error && error.message ? error.message : 'The desktop service did not respond.';
        if (message !== entry.read.error || revision !== entry.read.revision) {
          entry.read = {...entry.read, error: message, revision};
          publish(entry.read);
        }
      }
    }
    entry.running = false;
  }

  function queueRead(entry: ActiveTranscript, dirty = true) {
    if (entry !== selected) return;
    stopStream(entry, false);
    if (entry.loading) entry.loading.early = undefined;
    entry.dirty ||= dirty;
    clearTimeout(entry.timer);
    entry.timer = undefined;
    entry.pending = true;
    if (!entry.running) void drain(entry);
  }

  function refresh() {
    if (selected) queueRead(selected);
  }

  function invalidateCached(entry: CachedTranscript) {
    cacheCost -= entry.cost;
    entry.read = undefined;
    entry.cost = 0;
  }

  return {
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    getSnapshot: () => snapshot,
    getLayoutSnapshot: () => layout,
    getOutputRate() {
      const sample = selected?.stream?.output;
      return sample && now() - sample.last < outputIdleMs ? sample.rate : undefined;
    },
    getCached,
    refresh,
    select(id: string | null, revision: number, sending: boolean) {
      if (selected?.id === id) {
        if (selected.revision !== revision || selected.sending !== sending) {
          selected.revision = revision;
          selected.sending = sending;
          selected.generation++;
          refresh();
        }
        return;
      }
      if (selected) {
        clearTimeout(selected.timer);
        if (selected.loading) selected.loading.early = undefined;
        stopStream(selected, true);
        remember(selected);
      }
      if (id === null) {
        selected = undefined;
        publish(emptyRead);
        return;
      }
      const read = getCached(id, revision);
      const cached = dropCached(id);
      const entry: ActiveTranscript = selected = {id, revision, sending, read: read ? {...read, revalidating: true} : {id},
        checkedAt: cached?.checkedAt ?? 0, turn: cached?.turn, dirty: !read || sending, generation: 0, pending: false, running: false};
      publish(entry.read);
      queueRead(entry, false);
    },
    invalidate({resync, changed, removed, deltas}: SessionInvalidation) {
      if (resync) {
        for (const entry of cache.values()) invalidateCached(entry);
      } else {
        for (const id of changed) {
          const entry = cache.get(id);
          if (entry) invalidateCached(entry);
        }
      }
      for (const id of removed) dropCached(id);
      if (!selected) return;
      const entry = selected;
      if (removed.includes(entry.id)) {
        entry.generation++;
        entry.turn = undefined;
        retireStream(entry, entry.read.data?.stream);
        stopStream(entry, false);
        entry.read = {id: entry.id};
        publish(entry.read);
        queueRead(entry);
      } else if (resync) {
        queueRead(entry);
      } else if (changed.includes(entry.id) && !receiveDeltas(entry, deltas)) {
        // Start turns immediately. Keep the existing throttle for tool output
        // and history-only sources, which still need full projections.
        const data = entry.read.data;
        if ((data?.stream !== undefined && data.composerActivity?.kind !== 'tool') || entry.loading?.early) {
          queueRead(entry);
        } else {
          entry.dirty = true;
          entry.timer ??= setTimeout(() => queueRead(entry), transcriptCoalesceMs);
        }
      }
    },
  };
}
