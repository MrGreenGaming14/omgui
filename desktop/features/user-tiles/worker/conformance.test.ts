import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {test} from 'node:test';
import {open} from './runtime';
import {transform} from './transform';
import {tileData, validateSubscriptions, validateUpdate, validateView} from '../shared/contract';

const fixtures = new URL('./fixtures/', import.meta.url);
const read = (name: string) => readFileSync(new URL(name, fixtures), 'utf8');
for (const name of ['checklist', 'git_status', 'session_monitor', 'strict', 'missing_fn', 'unsupported_api']) {
  test('tile API v2: ' + name, () => {
    const cases = JSON.parse(read(name + '.json'));
    const source = read(name + '.ts.txt');
    const compile = () => open(transform(source, cases.api), cases.capabilities ?? []);
    if (cases.compile_error) return assert.throws(compile, new RegExp(cases.compile_error));
    const tile = compile();
    let state: unknown;
    for (const [i, step] of cases.steps.entries()) {
      if ('state' in step) state = step.state;
      const run = () => {
        if (step.init) return state = tile.init(step.init.params ?? {}, step.init.saved ?? null);
        if (step.view) return tile.view(state, step.view);
        if (step.subscriptions) return tile.subscriptions(state, step.subscriptions);
        const result = tile.update(state, step.event, {});
        state = result.state;
        return result;
      };
      if (step.error) assert.throws(run, new RegExp(step.error), 'step ' + i);
      else assert.deepEqual(structuredClone(run()), step.expect, 'step ' + i);
    }
  });
}

test('bounds and validates deeply nested state, views and call results', () => {
  const text = {type: 'text', props: {text: 'x'}};
  for (const node of [{...text, props: []}, {...text, id: 4}, {...text, children: text}, {...text, hidden: true},
    {type: 'column', children: Array(2_000).fill(text)}, {type: 'list', id: 'a', props: {label: 'List', items: [{id:'x'}]}},
    {type: 'text', props: JSON.parse('{"text":"x","__proto__":{}}')}]) {
    assert.throws(() => validateView(tileData(node)), /Invalid user tile view/);
  }
  let nested: unknown = null;
  for (let i = 0; i < 140; i++) nested = [nested];
  assert.throws(() => tileData(nested), /nesting/);
  assert.throws(() => tileData({type: 'text', props: {text: 'x'.repeat(1_048_576)}}), /size|1 MiB/);
  assert.throws(() => validateSubscriptions(Array(17).fill({sub: 'timer', id: 't', ms: 250}), ['timer']), /limit 16/);
  for (const path of ['../file', '/a', 'C:/file', 'profile:../f', 'a\\..\\file', '']) {
    assert.throws(() => validateSubscriptions([{sub:'watch', id:'a', path}], ['fs.read']), /Invalid watch path/);
    assert.throws(() => validateUpdate({state:null, effects:[{effect:'read_file', req:'a', path}]}, ['fs.read']), /Invalid read_file path/);
  }
});
