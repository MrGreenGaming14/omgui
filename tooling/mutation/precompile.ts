import {execFileSync} from 'node:child_process';
import {devNull} from 'node:os';
import {fileURLToPath} from 'node:url';
import {cargoWorkspace} from '../verification/discovery-cargo.ts';
import {git} from '../verification/discovery-git.ts';
import {language} from './discover.ts';
import {rustSuite} from './run.ts';

const root = fileURLToPath(new URL('../../', import.meta.url));
const base = git(root, 'merge-base', process.argv[2], 'HEAD').trim();
const paths = git(root, 'ls-files', '-z').split('\0').filter(Boolean);
const cargo = cargoWorkspace(root, paths);
const options = {cwd: root, stdio: 'inherit'} as const;
const compiled = new Set<string>();
let stub = false;
let netd = false;
for (const file of git(root, 'diff', '--name-only', '-z', '--diff-filter=AMRT', base, '--').split('\0')) {
  if (language(file) !== 'rust') continue;
  const {job, packages} = rustSuite(cargo, file);
  stub ||= job.stub;
  netd ||= job.netd;
  const key = JSON.stringify(packages);
  if (compiled.has(key)) continue;
  compiled.add(key);
  execFileSync('cargo', ['test', '--locked', '--profile', 'ci', '--no-run', ...packages], options);
}
if (stub) execFileSync('cargo', ['build', '--locked', '--profile', 'ci', '-p', 'omgui-sandbox-stub'], options);
if (netd) execFileSync('go', ['build', '-C', 'netd', '-buildvcs=false', '-tags', 'omgui_netd_test', '-o', devNull, './cmd/omgui-netd'], options);
