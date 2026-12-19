import {execFileSync} from 'node:child_process';
import {readFileSync, statSync} from 'node:fs';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {parseArgs} from 'node:util';
import policy from './imports.json';
import {scan} from './scan.ts';

const root = fileURLToPath(new URL('../../', import.meta.url));
const {values, positionals} = parseArgs({
  options: {comments: {type: 'boolean'}, imports: {type: 'boolean'}, observed: {type: 'boolean'}},
  allowPositionals: true,
});
const all = !values.observed && !values.comments && !values.imports;
const comments = !values.observed && (!values.imports || values.comments);
const imports = !!values.observed || !values.comments || values.imports;

function repositoryFiles() {
  const args = ['ls-files', '-z', '--cached'];
  if (comments) args.push('--others', '--exclude-standard');
  else args.push('--', 'desktop');
  const paths = execFileSync('git', args, {cwd: root, encoding: 'utf8'}).split('\0');
  return paths.filter(path => path && statSync(join(root, path), {throwIfNoEntry: false})?.isFile());
}

const decoder = new TextDecoder('utf-8', {fatal: true});
function read(path: string) {
  const data = readFileSync(join(root, path));
  try {
    return decoder.decode(data).replace(/\r\n?/g, '\n');
  } catch (error) {
    if (!(error instanceof TypeError)) throw error;
  }
}

const {problems, observed} = scan(positionals.length ? positionals : repositoryFiles(), read, {
  comments: !!comments, input: all, platform: all, rustPlatform: all,
  policy: imports ? policy : undefined, root,
});
if (values.observed && observed) {
  const edges = Object.fromEntries([...observed.keys()].sort().map(key => [key, [...observed.get(key)!].sort()]));
  console.log(JSON.stringify(edges, null, 2));
} else if (problems.length) {
  for (const [path, line, message] of problems) {
    console.log(`${path}${line ? `:${line}` : ''}: ${message}`);
    if (process.env.GITHUB_ACTIONS === 'true') console.log(`::error file=${path},line=${line || 1}::${message}`);
  }
  console.error(`${problems.length} problem(s) in ${new Set(problems.map(([path]) => path)).size} file(s)`);
  process.exitCode = 1;
}
