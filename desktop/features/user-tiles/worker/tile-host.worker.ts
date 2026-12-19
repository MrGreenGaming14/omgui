import {open} from './runtime';
import {transform} from './transform';
import type {Render, Request, Result, WorkerCall} from '../shared/protocol';
import {hostCall} from './host';
import {parseTileEvent} from '../shared/wiring';

const live = new Map<string, {tile: ReturnType<typeof open>; state: unknown; revision?: string}>();
const compiled = new Map<string, string>();

function program(source: string) {
  const cached = compiled.get(source);
  if (cached) return cached;
  const code = transform(source);
  if (compiled.size === 64) compiled.delete(compiled.keys().next().value!);
  compiled.set(source, code);
  return code;
}

function render({instance, source, saved, snapshot, event, sessionRead, revision, initialize, events, reply}: Render): Result {
  if (initialize && initialize.protocol !== 1) throw new Error('Unsupported Host RPC protocol');
  const manifest = initialize?.manifest;
  const owner = manifest?.id;
  const permissions = manifest?.permissions;
  const ctx = {instance, extension: owner, session: null, busy: false, project: null, cwd: '', profile: '', theme: '', tiles: [], draft: '', size: {width: 0, height: 0}};
  const cached = instance && !snapshot ? live.get(instance) : undefined;
  const local = cached?.revision === revision ? cached : undefined;
  if (reply && !local) throw new Error('Tile was released while awaiting a host call');
  const caps = sessionRead ? ['session.read'] : [];
  if (permissions?.includes('exec.gated')) caps.push('shell');
  if (permissions?.includes('storage.extension')) caps.push('fs.read');
  if (permissions?.includes('sessions.send')) caps.push('prompt');
  const tile = local?.tile ?? open(program(source), caps);
  let state = local ? local.state : tile.init({}, saved);
  let persist: unknown;
  let calls: WorkerCall[] | undefined;
  function apply(input: unknown) {
    if (snapshot) throw new Error('A selected session is read-only');
    const update = tile.update(state, input, ctx);
    state = update.state;
    for (const effect of update.effects) {
      if (effect.effect === 'persist') persist = effect.value;
      else {
        if (!owner) throw new Error('Only local state persistence is supported without a host');
        calls ??= [];
        if (calls.length >= 64) throw new Error('Tile RPC limit exceeded');
        calls.push(hostCall(effect, owner));
      }
    }
  }
  if (events) for (const {method, params} of events) apply({kind: method, value: params});
  if (event) apply(parseTileEvent(event));
  if (reply) apply(reply);
  if (snapshot) {
    const scoped = {...ctx, session: snapshot.session};
    const subscriptions = tile.subscriptions(state, scoped);
    if (subscriptions.length) {
      for (const {id} of subscriptions) {
        const update = tile.update(state, {kind: 'session', id, value: snapshot}, {...ctx, session: snapshot.session, busy: snapshot.busy});
        if (update.effects.some(effect => effect.effect !== 'persist')) throw new Error('Only local state persistence is supported');
        state = update.state;
      }
      return {node: tile.view(state, {...ctx, session: snapshot.session, busy: snapshot.busy})};
    }
  }
  const node = tile.view(state, ctx);
  if (instance && !snapshot) live.set(instance, {tile, state, revision});
  return {node, persist, calls};
}

self.onmessage = ({data}: MessageEvent<Request>) => {
  if ('release' in data) {
    live.delete(data.release);
    return;
  }
  try {
    self.postMessage(render(data));
  } catch (error) {
    live.delete(data.instance);
    const detail = error instanceof Error && Object.getOwnPropertyDescriptor(error, 'message')?.value;
    const message = typeof detail === 'string' ? detail.slice(0, 512) : 'Tile execution failed';
    self.postMessage({error: error instanceof SyntaxError ? 'Compile user tile: ' + message : message});
  }
};
