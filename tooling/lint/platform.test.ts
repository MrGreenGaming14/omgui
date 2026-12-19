import assert from 'node:assert/strict';
import {test} from 'node:test';
import {scan} from './scan.ts';

function violations(paths: string[], text: string) {
  return scan(paths, () => text, {comments: false, platform: true, root: '.'}).problems;
}

test('desktop product layers reject platform branches outside their platform modules', () => {
  const paths = [
    'desktop/addon/build.mjs', 'desktop/app/renderer/index.tsx', 'desktop/features/chat/host/server.ts',
    'desktop/features/chat/renderer/nested/Chat.tsx', 'desktop/features/chat/shared/state.ts', 'desktop/ui/keymap.ts',
  ];
  const problems = violations(paths, 'const name = process.platform;');
  assert.deepEqual(problems.map(([path]) => path), paths);
  assert.match(problems[0][2], /platform.ts/);
});

test('platform lint catches OS names, path flavors, and Node platform access', () => {
  const lines = [
    'if (target === "win32") quit();', 'if ("darwin" !== target) run();', 'switch (target) { case "linux": break; }',
    'path.win32.resolve(file);', 'path["posix"].join(base, file);', 'import {win32 as paths} from "node:path";',
    'os.platform();', 'process?.["platform"];', 'const {platform: host} = process;',
    'require("node:os").platform();', 'const {platform} = require("process");',
    'import {platform as current} from "node:os";', 'import * as system from "os"; system.platform();',
  ];
  const problems = violations(['desktop/app/host/main.ts'], lines.join('\n'));
  assert.deepEqual(problems.map(([, line]) => line), lines.map((_, i) => i + 1));
});

test('platform modules, tooling, packaging, tests and verification scenarios are exempt', () => {
  assert.deepEqual(violations([
    'desktop/app/host/platform.ts', 'desktop/addon/platform.mjs', 'desktop/features/chat/shared/platform.ts',
    'desktop/ui/keymap.test.ts', 'desktop/addon/test.mjs', 'desktop/features/chat/verify/chat.runtime.mjs',
    'desktop/build/build.mjs', 'tooling/driver/run.mjs',
  ], 'process.platform === "win32";'), []);
  assert.deepEqual(violations(['desktop/ui/keymap.ts'], 'const label = "process.platform"; format(options.platform);'), []);
});
