import {execFileSync} from 'node:child_process';
import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {registersTests, scriptFile} from './discovery-tests.ts';
import {platforms} from './platforms.ts';
import {rustInventory} from './rust-inventory.ts';
import type {RustInventory} from './rust-inventory.ts';

const testLike = /(^|\/)(tests?|__tests__|spec)\/|[._-](test|spec)\.[^/]+$|(^|\/)test[_-][^/]+$/;
const desktop = /^desktop\/(?:features\/[^/]+\/(?:verify\/[^/]+\.mjs|native\/[^/]+\.test\.mjs)|addon\/test\.mjs)$/;
interface GoTest {path: string; platform: string; suite: string}
export interface Inventory {
  root: string;
  files: Set<string>;
  items: Set<string>;
  rust: RustInventory;
  go: GoTest[];
  cases: Map<string, string[]>;
  invalid: Set<string>;
}

export function inventory(root: string): Inventory {
  const run = (cmd: string, ...args: string[]) => execFileSync(cmd, args, {cwd: root, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024});
  const files = new Set(run('git', 'ls-files', '-z').split('\0').filter(path => path && !/(^|\/)(node_modules|target)\//.test(path)));
  const rust = rustInventory(root, files);
  const items = new Set(rust.targets.map(target => target.path));
  const go: GoTest[] = files.has('netd/go.mod') ? JSON.parse(run('python3', fileURLToPath(new URL('../../.github/ci/ci_go.py', import.meta.url)), ...platforms.map(p => p.go))) : [];
  const cases = new Map<string, string[]>();
  const invalid = rust.invalid;
  for (const path of files) {
    if (rust.unsupported.includes(path) || rust.manualOnly.has(path) && !invalid.has(path)) continue;
    if (path.endsWith('.go')) {
      const text = readFileSync(join(root, path), 'utf8');
      const names = [...text.matchAll(/^\s*func\s+((?:Test|Fuzz|Benchmark)\w*)\s*\(/gm)].map(match => match[1]);
      if (/\bt\.Skip\(\s*(?:"\s*")?\s*\)/.test(text)) invalid.add(path);
      if (names.length || path.endsWith('_test.go')) {
        items.add(path);
        cases.set(path, names.filter(name => name !== 'TestMain'));
      }
    } else if (scriptFile.test(path)) {
      const text = readFileSync(join(root, path), 'utf8');
      if (registersTests(path, text, true)) {
        items.add(path);
        if (/\b(?:test|it|describe|t)\.skip\(\s*(?:['"]\s*['"]\s*)?[,)]/.test(text)) invalid.add(path);
      }
    }
    if (testLike.test(path) || desktop.test(path) || rust.tests.has(path) || /^\.github\/ci\/test[^/]*\.py$/.test(path)) items.add(path);
  }
  return {root, files, items, rust, go, cases, invalid};
}
