import type {Transcript} from '../shared/api';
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
}

type Turn = {key: string | undefined; at: number};
type CachedTranscript = {read?: TranscriptRead; checkedAt: number; turn?: Turn; cost: number};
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
  timer?: ReturnType<typeof setTimeout>;
};

const emptyRead: TranscriptRead = {id: null};
const cacheAgeMs = 2 * 60_000;
const cacheLimit = 6;
const cacheBudget = 2_000_000;
const transcriptCoalesceMs = 100;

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

export function createTranscriptStore(load: (id: string) => Promise<Transcript>, now = () => performance.now()) {
  const listeners = new Set<() => void>();
  const cache = new Map<string, CachedTranscript>();
  let cacheCost = 0;
  let selected: ActiveTranscript | undefined;
  let snapshot = emptyRead;

  function publish(read: TranscriptRead) {
    if (read === snapshot) return;
    snapshot = read;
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

  async function drain(entry: ActiveTranscript) {
    entry.running = true;
    while (entry === selected && entry.pending) {
      entry.pending = false;
      const {generation, revision} = entry;
      try {
        const data = await load(entry.id);
        if (entry !== selected || generation !== entry.generation) continue;
        const previous = entry.read;
        if (data.working) {
          const key = turnKey(data);
          if (!entry.turn || entry.turn.key !== key) entry.turn = {key, at: now()};
        } else {
          entry.turn = undefined;
        }
        entry.checkedAt = now();
        entry.dirty = entry.pending || entry.timer !== undefined;
        const unchanged = previous.data && sameTranscript(previous.data, data);
        if (!unchanged || previous.error || previous.revalidating || previous.revision !== revision || previous.startedAt !== entry.turn?.at) {
          entry.read = {id: entry.id, data: unchanged ? previous.data : data, revision, startedAt: entry.turn?.at};
          publish(entry.read);
        }
      } catch (error) {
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

  function queueRead(entry: ActiveTranscript) {
    clearTimeout(entry.timer);
    entry.timer = undefined;
    entry.pending = true;
    if (!entry.running) void drain(entry);
  }

  function refresh() {
    if (!selected) return;
    selected.dirty = true;
    queueRead(selected);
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
        remember(selected);
      }
      if (id === null) {
        selected = undefined;
        publish(emptyRead);
        return;
      }
      const read = getCached(id, revision);
      const cached = dropCached(id);
      selected = {id, revision, sending, read: read ? {...read, revalidating: true} : {id}, checkedAt: cached?.checkedAt ?? 0, turn: cached?.turn,
        dirty: !read || sending, generation: 0, pending: false, running: false};
      publish(selected.read);
      queueRead(selected);
    },
    invalidate({resync, changed, removed}: SessionInvalidation) {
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
      if (removed.includes(selected.id)) {
        selected.generation++;
        selected.turn = undefined;
        selected.read = {id: selected.id};
        publish(selected.read);
        refresh();
      } else if (resync) {
        refresh();
      } else if (changed.includes(selected.id)) {
        // Coalesce a streaming burst without losing the read after an
        // invalidation that arrives during an older request.
        const entry = selected;
        entry.dirty = true;
        entry.timer ??= setTimeout(() => queueRead(entry), transcriptCoalesceMs);
      }
    },
  };
}
