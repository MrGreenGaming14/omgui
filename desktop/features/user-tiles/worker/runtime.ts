import 'ses';
import {fx, sub, tileData, ui, validateState, validateSubscriptions, validateUpdate, validateView} from '../shared/contract';
import type {Json} from '../../../app/shared/validation';

lockdown({reporting: 'none'});

const globals = new Set([
  'Infinity', 'NaN', 'undefined', 'Array', 'Boolean', 'Error', 'JSON', 'Map', 'Math', 'Number', 'Object',
  'RegExp', 'Set', 'String', 'Symbol', 'parseFloat', 'parseInt', 'ui', 'fx', 'sub', 'host', '__tileMeter',
]);
// Like fx.task, calls are inert data until returned by update(). Never expose
// a Promise, port or callback from outside the compartment to the script.
const catalog = harden({ui, fx, sub, host: {
  call(method: string, params: unknown) { return {effect: 'rpc', method, params}; },
}});

type Entry = (...args: unknown[]) => unknown;
interface Program {
  init: Entry;
  view: Entry;
  update: Entry;
  subscriptions?: Entry;
}

export function open(code: string, caps: string[]) {
  let left = 1_000;
  const exhausted = harden(new RangeError('Tile budget exhausted'));
  const oversized = harden(new RangeError('Tile value too large'));
  const meter = harden((value: unknown) => {
    if (--left < 0) throw exhausted;
    if ((Array.isArray(value) && value.length > 10_000) || (typeof value === 'string' && value.length > 65_536)) throw oversized;
    return value;
  });
  const compartment = new Compartment({...catalog, __tileMeter: meter});
  const scope = compartment.globalThis;
  for (const name of Object.getOwnPropertyNames(scope)) if (!globals.has(name)) delete scope[name];
  Object.freeze(scope);
  const tile = compartment.evaluate(code) as Program;
  for (const key of ['init', 'view', 'update', 'subscriptions'] as const) {
    if (key === 'subscriptions' && tile[key] === undefined) continue;
    if (typeof tile[key] !== 'function') throw new SyntaxError('Missing function ' + key);
  }
  function call(fn: Entry, ...args: unknown[]) {
    left = 1_000;
    return tileData(meter(fn(...args)));
  }
  return {
    init(params: unknown, saved: unknown) {
      return validateState(call(tile.init, params, saved));
    },
    view(state: unknown, ctx: Json) {
      return validateView(call(tile.view, structuredClone(state), ctx));
    },
    update(state: unknown, event: unknown, ctx: Json) {
      return validateUpdate(call(tile.update, structuredClone(state), event, ctx), caps);
    },
    subscriptions(state: unknown, ctx: Json) {
      return tile.subscriptions ? validateSubscriptions(call(tile.subscriptions, structuredClone(state), ctx), caps) : [];
    },
  };
}
