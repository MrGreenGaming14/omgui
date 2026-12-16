import assert from 'node:assert/strict';
import {mkdirSync, readFileSync, symlinkSync, writeFileSync} from 'node:fs';
import {join} from 'node:path';
import {test} from 'node:test';
import {fileURLToPath} from 'node:url';
import {certificate, certify, schedule} from '../verification/certificate.ts';
import {inventory} from '../verification/inventory.ts';
import {analyze} from '../verification/plan.ts';
import {repository} from '../verification/repository.ts';
import {policy} from './discover.ts';
import {mutate} from './index.ts';

const input = 'desktop/app/compare.ts';
const unit = 'desktop/app/compare.test.ts';
const source = `export function greater(a: number, b: number) {
  return a > b;
}
export const unchanged = true;
`;
const weak = `import {test} from 'node:test';
import assert from 'node:assert/strict';
import {greater} from './compare.ts';
test('different numbers', () => assert.equal(greater(3, 2), true));`;
const strong = `${weak}\ntest('boundary', () => assert.equal(greater(2, 2), false));`;
const modules = fileURLToPath(new URL('../../desktop/node_modules', import.meta.url));

test('a surviving changed operator requires a fresh reason; a killed one cannot use it', t => {
  const {root, base, commit} = repository(t, {
    [input]: source.replace('a > b', 'a < b'), [unit]: weak, [policy]: '[]',
    'desktop/app/unrelated.test.ts': `import {test} from 'node:test'; test('unrelated', () => {throw new Error()});`,
  });
  commit({[input]: source});
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  const first = mutate(root, base);
  assert.equal(first.ok, false);
  assert.deepEqual(first.files.map(({checks}) => checks), [[unit]]);
  assert.deepEqual(first.results.map(({line, status}) => [line, status]), [[2, 'survived']]);
  const [{key}] = first.results;
  const path = join(root, policy);
  writeFileSync(path, JSON.stringify([{key, reason: 'Equal inputs are forbidden by the caller'}]));
  writeFileSync(join(root, input), '\n' + source);
  assert.equal(mutate(root, base).ok, true);
  writeFileSync(join(root, unit), strong);
  const stale = mutate(root, base);
  assert.equal(stale.ok, false);
  assert.match(stale.violations[0], /unused equivalent/);
  writeFileSync(path, '[]');
  const killed = mutate(root, base);
  assert.equal(killed.ok, true);
  assert.deepEqual(killed.results.map(result => result.status), ['killed']);
  assert.equal(readFileSync(join(root, input), 'utf8'), '\n' + source);
  writeFileSync(path, JSON.stringify([{key, reason: ' '}]));
  assert.throws(() => mutate(root, base), /invalid or duplicate/);
});

test('untracked JS with Unicode and identical arrow bodies produces distinct fingerprints', t => {
  const {root, base} = repository(t, {[policy]: '[]'});
  mkdirSync(join(root, 'desktop/app'), {recursive: true});
  writeFileSync(join(root, 'desktop/app/limits.js'), `export const café = n => n > Infinity;\nexport const thé = n => n > Infinity;`);
  const report = mutate(root, base);
  assert.equal(report.survivors, 2);
  assert.notEqual(report.results[0].key, report.results[1].key);
  assert.deepEqual(report.results.map(result => result.line).sort(), [1, 2]);
});

test('a broken baseline is not a kill', t => {
  const {root, base, commit} = repository(t, {[unit]: strong});
  commit({[input]: source.replace('a > b', 'a < b')});
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  assert.throws(() => mutate(root, base), /Unmodified tests failed/);
});

test('expensive checks reduce a reproducible sample; untested code fails', t => {
  const {root, base, commit} = repository(t, {[unit]: weak});
  commit({[input]: source + 'export const flags = [true, false, true, false];'});
  symlinkSync(modules, join(root, 'desktop/node_modules'), 'junction');
  const history = join(root, 'timings.json');
  const original = process.env.OMGUI_TIMINGS;
  t.after(() => {
    if (original === undefined) delete process.env.OMGUI_TIMINGS;
    else process.env.OMGUI_TIMINGS = original;
  });
  process.env.OMGUI_TIMINGS = history;
  writeFileSync(history, JSON.stringify({'app.compare': {tier: 'unit', platform: process.platform, file: unit, durationMs: 35000, executed: true}}));
  const a = mutate(root, base);
  const b = mutate(root, base);
  assert.equal(a.sampled, 1);
  assert.equal(a.total, 6);
  assert.equal(a.results[0].key, b.results[0].key);
  writeFileSync(join(root, unit), '');
  const untested = mutate(root, base);
  assert.equal(untested.ok, false);
  assert.equal(untested.survivors, untested.budget.fileCount);
});

test('only product and equivalent changes require independent execution evidence', t => {
  const {root, base, commit} = repository(t, {[input]: source, [policy]: '[]'});
  const tests = commit({[unit]: weak});
  assert.equal(certify(root, base).obligations.some(o => o.job === 'mutation'), false);
  const change = commit({[input]: source.replace('a > b', 'a < b')});
  const cert = certify(root, tests);
  const obligation = cert.obligations.find(o => o.job === 'mutation')!;
  assert.equal(obligation.selected, true);
  assert.equal(obligation.ran, false);
  assert.ok(cert.marked.includes(obligation.node));
  assert.deepEqual(obligation.expected, ['mutation']);
  commit({[policy]: '[ ]'});
  assert.ok(certify(root, change).obligations.some(o => o.job === 'mutation'));
  const analysis = analyze(root, change, 'HEAD', {name: 'merge_group', ref: '', mutationBase: tests});
  assert.ok(analysis.plan.mutation.includes(input));
  const scheduled = schedule(analysis.plan);
  scheduled.outputs.mutation_key = '';
  assert.throws(() => certificate(inventory(root), analysis, scheduled), /Not wired: linux mutation/);
});
