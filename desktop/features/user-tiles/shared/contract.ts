import {fitsUtf8, hasExactKeys, isRecord, type Json} from '../../../app/shared/validation';
import type {TileNode} from './api';

const maxResult = 1 << 20;
const maxState = 256 << 10;
const maxNodes = 2_000;
const maxCollection = 10_000;

type Check = (value: unknown) => boolean;
type Fields = Record<string, Check>;
const str = (value: unknown) => typeof value === 'string';
const bool = (value: unknown) => typeof value === 'boolean';
const num = (value: unknown): value is number => typeof value === 'number' && Number.isFinite(value);
const uint = (value: unknown): value is number => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
const one = (...values: string[]): Check => value => str(value) && values.includes(value);
const optional = (check: Check): Check => value => value === undefined || check(value);
const array = (check: Check): Check => value => Array.isArray(value) && value.every(check);
const object = (fields: Fields): Check => value => isRecord(value) && Object.keys(value).every(k => Object.hasOwn(fields, k)) &&
  Object.entries(fields).every(([k, check]) => check(value[k]));
const tone = optional(one('normal', 'muted', 'faint', 'ok', 'warn', 'danger', 'accent'));
const role = optional(one('title', 'heading', 'body', 'label', 'caption', 'mono'));
const width = optional(value => num(value) || value === 'fill' || value === 'shrink');
const spacing = optional(one('xs', 's', 'm', 'l', 'xl'));
const box = {width, height: width, spacing, padding: spacing, align: optional(one('start', 'center', 'end'))};
const selected = optional(str);
const options = array(object({value: str, label: str}));
const input = {label: str, value: optional(str), placeholder: optional(str)};
const tree: Check = array(object({id: str, text: str, children: optional(value => tree(value))}));
const path: Check = value => {
  if (!str(value)) return false;
  const relative = value.replace(/^profile:/, '');
  return !!relative && !/^[\\/]|[:\0]/.test(relative) && !relative.split(/[\\/]/).includes('..');
};

interface NodeSpec {
  props: Fields;
  form: 'many' | 'one' | 'bare' | 'section' | 'control' | 'primary';
}
const control = (props: Fields): NodeSpec => ({form: 'control', props: {label: str, ...props}});
const primary = (props: Fields): NodeSpec => ({form: 'primary', props});
const nodes: Record<string, NodeSpec> = {
  column: {form: 'many', props: box}, row: {form: 'many', props: {...box, wrap: optional(bool)}},
  stack: {form: 'many', props: {}},
  scroll: {form: 'one', props: {direction: optional(one('vertical', 'horizontal', 'both')), height: width}},
  spacer: {form: 'bare', props: {width, height: width}}, divider: {form: 'bare', props: {}},
  section: {form: 'section', props: {title: str, open: optional(bool)}},
  card: {form: 'many', props: {...box, surface: optional(one('card', 'raised', 'well', 'attention', 'none')),
    label: optional(str), selected: optional(bool)}},
  text: primary({text: str, role, tone, wrap: optional(bool), width}), markdown: primary({text: str}),
  code: primary({text: str, lang: optional(str)}), badge: primary({text: str, tone}), icon: primary({name: str, role, tone}),
  image: primary({path, width}),
  button: control({tone: optional(one('primary', 'secondary', 'danger', 'ghost')), icon: optional(str),
    disabled: optional(bool), compact: optional(bool)}),
  checkbox: control({checked: optional(bool)}), toggle: control({on: optional(bool)}),
  radio: control({options, selected}), select: control({options, selected, placeholder: optional(str)}),
  input: control({...input, secret: optional(bool), inline: optional(bool)}), textarea: control(input),
  number: control({value: optional(num), min: optional(num), max: optional(num), step: optional(num)}),
  slider: control({value: num, min: num, max: num, step: optional(num)}),
  list: control({items: array(object({id: str, text: str, detail: optional(str), badge: optional(str), tone})), selected}),
  table: control({columns: array(object({id: str, title: str, sortable: optional(bool), width: optional(uint)})),
    rows: array(object({id: str, cells: array(value => str(value) || num(value))})),
    sort: optional(object({column: str, desc: bool})), selected}),
  tree: control({nodes: tree, expanded: optional(array(str)), selected}),
  progress: primary({value: value => num(value) && value >= 0 && value <= 1, label: optional(str)}),
  spinner: {form: 'bare', props: {label: optional(str)}}, empty: primary({text: str, icon: optional(str)}),
};

function node(type: string, id?: string | null, props?: Json, children?: TileNode[]) {
  return {type, ...(id == null ? {} : {id}), ...(props ? {props} : {}), ...(children ? {children} : {})};
}

function helper(type: string, {form, props}: NodeSpec) {
  switch (form) {
    case 'many': return (...args: [Json, TileNode[]] | [TileNode[]]) => args.length === 1 ? node(type, null, undefined, args[0]) : node(type, null, ...args);
    case 'one': return (...args: [Json, TileNode] | [TileNode]) => args.length === 1 ? node(type, null, undefined, [args[0]]) : node(type, null, args[0], [args[1]]);
    case 'section': return (id: string, title: string, ...args: [Json, TileNode[]] | [TileNode[]]) => args.length === 1
      ? node(type, id, {title}, args[0]) : node(type, id, {...args[0], title}, args[1]);
    case 'bare': return (fields?: Json) => node(type, null, fields);
    case 'control': return (id: string, label: string, fields?: Json) => node(type, id, {...fields, label});
    case 'primary': {
      const [key] = Object.keys(props);
      return (value: unknown, fields?: Json) => node(type, null, {...fields, [key]: value});
    }
  }
}

export const ui = {node, ...Object.fromEntries(Object.entries(nodes).map(([type, spec]) => [type, helper(type, spec)]))};

export function validateView(root: unknown): TileNode {
  const ids = new Set<string>();
  let count = 0;
  function walk(value: unknown, depth: number): value is TileNode {
    if (depth > 128 || ++count > maxNodes) throw new RangeError('Invalid user tile view: tree limit exceeded');
    if (!isRecord(value) ||
        Object.keys(value).some(key => !['type', 'id', 'props', 'children'].includes(key))) return false;
    const {type, id, props = {}, children = []} = value;
    if (!str(type) || !Object.hasOwn(nodes, type)) throw new TypeError('Invalid user tile view: unknown node type');
    if (!isRecord(props) || !Array.isArray(children)) return false;
    const spec = nodes[type];
    if (id !== undefined) {
      if (!str(id) || ids.has(id)) throw new Error('Invalid user tile view: duplicate or invalid id');
      if (type === 'card' && !str(props.label)) throw new Error('Invalid user tile view: unlabeled card');
      ids.add(id);
    } else if (spec.form === 'control' || spec.form === 'section') throw new Error('Invalid user tile view: missing id');
    for (const key of Object.keys(props)) {
      if (!Object.hasOwn(spec.props, key)) throw new Error('Invalid user tile view: unknown prop ' + key);
    }
    for (const [key, check] of Object.entries(spec.props)) {
      if (!check(props[key])) throw new Error('Invalid user tile view: invalid or missing ' + key);
    }
    if (spec.form === 'one' && children.length !== 1) throw new Error('Invalid user tile view: expected one child');
    if (children.length && !['one', 'many', 'section'].includes(spec.form)) return false;
    if (children.length > maxNodes - count) throw new RangeError('Invalid user tile view: tree limit exceeded');
    return children.every(child => walk(child, depth + 1));
  }
  if (!walk(root, 0)) throw new TypeError('Invalid user tile view');
  return root;
}

type Calls = Record<string, [string | null, ...string[]]>;
const effects: Calls = {
  command: ['app', 'id'], prompt: ['prompt', 'text'], insert: ['prompt', 'text'], shell: ['shell', 'cmd'],
  open: ['app', 'tile'], close: ['app', 'tile'], focus: ['app', 'tile'], theme: ['app', 'name'], profile: ['app', 'name'],
  set: ['app', 'key', 'value'], notify: [null, 'text'], copy: [null, 'text'], persist: [null, 'value'],
  task: ['shell', 'req', 'cmd'], read_file: ['fs.read', 'req', 'path'],
  rpc: [null, 'method', 'params'],
};
const subscriptions: Calls = {
  timer: ['timer', 'id', 'ms'], session_events: ['session.read', 'id'], watch: ['fs.read', 'id', 'path'], stream: ['shell', 'id', 'cmd'],
};
function constructors(tag: string, specs: Calls) {
  return Object.fromEntries(Object.entries(specs).map(([name, [, ...keys]]) => [name, (...args: unknown[]) => {
    if (keys.length !== args.length) throw new TypeError('Wrong argument count');
    return {[tag]: name, ...Object.fromEntries(keys.map((key, i) => [key, args[i]]))};
  }]));
}
export const fx = constructors('effect', effects);
export const sub = constructors('sub', subscriptions);

function calls(tag: 'effect' | 'sub', values: unknown, caps: string[]): Json[] {
  const specs = tag === 'effect' ? effects : subscriptions;
  const limit = tag === 'effect' ? 64 : 16;
  if (!Array.isArray(values) || values.length > limit) throw new TypeError(tag + ' array limit ' + limit);
  const ids = new Set<string>();
  for (const item of values) {
    const name = isRecord(item) && item[tag];
    if (!str(name) || !Object.hasOwn(specs, name)) throw new TypeError('Unknown ' + tag);
    const [cap, ...keys] = specs[name];
    if (!hasExactKeys(item, [tag, ...keys])) throw new TypeError('Invalid fields for ' + name);
    if (cap && !caps.includes(cap)) throw new Error('Missing capability ' + cap);
    for (const key of keys) {
      if (name === 'persist') continue;
      if (name === 'rpc' && key === 'params') {
        if (!isRecord(item.params)) throw new TypeError('Invalid RPC parameters');
        continue;
      }
      if (key === 'ms' ? !uint(item.ms) || item.ms < 250 : key === 'path' ? !path(item.path) : !str(item[key])) {
        throw new TypeError('Invalid ' + name + ' ' + key);
      }
    }
    if (tag === 'sub' && str(item.id)) {
      if (ids.has(item.id)) throw new Error('Duplicate subscription id');
      ids.add(item.id);
    }
  }
  return values;
}

export function validateSubscriptions(value: unknown, caps: string[]) {
  return calls('sub', value, caps);
}

export function validateUpdate(value: unknown, caps: string[]) {
  const update = hasExactKeys(value, ['state', 'effects']) ? value : {state: value, effects: []};
  return {state: validateState(update.state), effects: calls('effect', update.effects, caps)};
}

export function validateState(value: unknown) {
  if (!fitsUtf8(JSON.stringify(value), maxState)) throw new RangeError('Tile state exceeds 256 KiB');
  return value;
}

export function tileData(value: unknown): unknown {
  let remaining = maxResult;
  function copy(input: unknown, depth: number): unknown {
    if (depth > 128 || --remaining < 0) throw new RangeError('Tile result exceeds size or nesting limit');
    if (str(input)) remaining -= input.length;
    if (input === null || str(input) || bool(input) || num(input)) return input;
    if (typeof input !== 'object') throw new TypeError('Unsupported tile result');
    if (Array.isArray(input)) {
      if (input.length > maxCollection) throw new RangeError('Invalid tile collection size');
      const values = [];
      for (let i = 0; i < input.length; i++) values.push(copy(Object.getOwnPropertyDescriptor(input, i)?.value, depth + 1));
      return values;
    }
    const proto = Object.getPrototypeOf(input);
    if (proto !== null && proto !== Object.prototype) throw new TypeError('Invalid tile collection');
    const keys = Object.keys(input);
    if (keys.length > maxCollection) throw new RangeError('Invalid tile collection size');
    const output: Json = Object.create(null);
    for (const key of keys) {
      remaining -= key.length;
      const descriptor = Object.getOwnPropertyDescriptor(input, key)!;
      output[key] = copy(descriptor.value, depth + 1);
    }
    return output;
  }
  const result = copy(value, 0);
  if (remaining < 0 || !fitsUtf8(JSON.stringify(result), maxResult)) throw new RangeError('Tile result exceeds 1 MiB');
  return result;
}
