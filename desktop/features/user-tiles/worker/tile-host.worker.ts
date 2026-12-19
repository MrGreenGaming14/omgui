import {open} from './runtime';
import {transform} from './transform';
import type {Render, Request, Result} from '../shared/protocol';
import {parseTileEvent} from '../shared/userTiles';

const live = new Map<string, {tile: ReturnType<typeof open>; state: unknown}>();
const compiled = new Map<string, string>();

function program(source: string) {
  const cached = compiled.get(source);
  if (cached) return cached;
  const code = transform(source);
  if (compiled.size === 64) compiled.delete(compiled.keys().next().value!);
  compiled.set(source, code);
  return code;
}

function render({instance, source, saved, snapshot, event, sessionRead}: Render): Result {
  const ctx = {instance, session: null, busy: false, project: null, cwd: '', profile: '', theme: '', tiles: [], draft: '', size: {width: 0, height: 0}};
  const local = instance && !snapshot ? live.get(instance) : undefined;
  const tile = local?.tile ?? open(program(source), sessionRead ? ['session.read'] : []);
  let state = local ? local.state : tile.init({}, saved);
  let persist: unknown;
  if (event) {
    if (snapshot) throw new Error('A selected session is read-only');
    const update = tile.update(state, parseTileEvent(event), ctx);
    state = update.state;
    for (const effect of update.effects) {
      if (effect.effect !== 'persist') throw new Error('Only local state persistence is supported');
      persist = effect.value;
    }
  }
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
  if (instance && !snapshot) live.set(instance, {tile, state});
  return {node, persist};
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
