import {spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, posix} from 'node:path';
import type {Catalog, Check} from './catalog.ts';
import {consumersOf} from './graph.ts';
import {fingerprint} from './result-state.ts';

interface Entry {
  file: string;
  source: string;
  latest: string[];
  known: string[];
}

const traceOptions = ['--seccomp-bpf', '-f', '-qq', '-z', '-y', '-xx', '-e', 'trace=open,openat,openat2'];
const generated = /(?:^|\/)(?:\.git|node_modules)\/|^(?:desktop\/(?:dist|native)|target)\//;
let tracer: {path: string | undefined; available: boolean} | undefined;

export function tracingAvailable() {
  if (process.platform !== 'linux') return false;
  const path = process.env.PATH;
  if (!tracer || tracer.path !== path) {
    const probe = spawnSync('strace', [...traceOptions, '-o', '/dev/null', '--', '/bin/true'], {stdio: 'ignore'});
    tracer = {path, available: probe.status === 0};
  }
  return tracer.available;
}

function eligible(check: Check) {
  return check.tier !== 'static' && (!check.platforms || check.platforms.includes(process.platform));
}

function inputPath(path: unknown): path is string {
  return typeof path === 'string' && path !== '' && path !== '.' && path !== '..' && !path.startsWith('../')
    && !path.startsWith('/') && !path.endsWith('/') && !path.includes('\0') && posix.normalize(path) === path && !generated.test(path);
}

function tracked(root: string) {
  const result = spawnSync('git', ['ls-files', '--stage', '-z'], {cwd: root, encoding: 'utf8', maxBuffer: 8 * 1024 * 1024});
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(result.stderr.trim() || 'Unable to list tracked verification inputs');
  const paths = new Set<string>();
  for (const entry of result.stdout.split('\0')) {
    if (!/^100(?:644|755) /.test(entry)) continue;
    const path = entry.slice(entry.indexOf('\t') + 1);
    if (inputPath(path)) paths.add(path);
  }
  return paths;
}

function traceInputs(log: string, root: string) {
  const prefix = Buffer.from(root.endsWith('/') ? root : root + '/').toString('hex').replace(/../g, '\\x$&');
  const read = /(?:, |\{flags=)(O_(?:RDONLY|RDWR)\b[^,)}]*)[,)}].* = \d+<((?:\\x[\da-f]{2})+)>$/;
  const pending = new Map<string, string>();
  const inputs = new Set<string>();
  for (const [line] of log.matchAll(/[^\n]+/g)) {
    const call = /^(\d+)\s+(.*)$/.exec(line);
    if (!call) continue;
    const [, pid, text] = call;
    let syscall = text;
    if (/^open(?:at2?)?\(/.test(text)) {
      if (text.endsWith('<unfinished ...>')) {
        pending.set(pid, text.slice(0, -'<unfinished ...>'.length));
        continue;
      }
    } else {
      const resumed = /^<\.\.\. open(?:at2?)? resumed>(.*)$/.exec(text);
      if (!resumed) continue;
      const start = pending.get(pid);
      if (!start) continue;
      pending.delete(pid);
      syscall = start + resumed[1];
    }
    const matched = read.exec(syscall);
    if (!matched || !matched[2].startsWith(prefix) || /\bO_(?:CREAT|TRUNC|TMPFILE|PATH)\b/.test(matched[1])) continue;
    const path = Buffer.from(matched[2].slice(prefix.length).replaceAll('\\x', ''), 'hex').toString('utf8');
    if (inputPath(path)) inputs.add(path);
  }
  return inputs;
}

function digest(value: string) {
  return createHash('sha256').update(value).digest('hex');
}

function directory(root: string) {
  return join(tmpdir(), `omgui-observations-v1-${process.getuid?.() ?? 'user'}`, digest(root));
}

function entryPath(root: string, check: Check) {
  return join(directory(root), `${digest(check.id)}.json`);
}

function readEntry(root: string, check: Check): Entry | undefined {
  try {
    const entry: Partial<Entry> | null = JSON.parse(readFileSync(entryPath(root, check), 'utf8'));
    if (entry?.file !== check.file || typeof entry.source !== 'string' || !Array.isArray(entry.latest) || !Array.isArray(entry.known)) return;
    return {file: entry.file, source: entry.source, latest: entry.latest.filter(inputPath), known: entry.known.filter(inputPath)};
  } catch (error) {
    if (!(error instanceof SyntaxError) && (error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
  }
}

export function createObserver(root: string) {
  root = realpathSync(root);
  let paths: Set<string> | undefined;
  return (checks: readonly Check[]) => {
    const [check] = checks;
    const enabled = checks.length === 1 && eligible(check) && tracingAvailable();
    let temporary: string | undefined;
    let source: string | null = null;
    return {
      wrap(command: string, args: string[]) {
        if (!enabled || !inputPath(check.file)) return {command, args};
        source = fingerprint(join(root, check.file));
        if (source === null) return {command, args};
        temporary = mkdtempSync(join(tmpdir(), 'omgui-observe-'));
        return {command: 'strace', args: [...traceOptions, '-o', join(temporary, 'trace'), '--', command, ...args]};
      },
      finish(passed: readonly string[] = []) {
        if (!temporary) return false;
        try {
          if (source === null || !passed.includes(check.id) || source !== fingerprint(join(root, check.file))) return false;
          let log: string;
          try {
            log = readFileSync(join(temporary, 'trace'), 'utf8');
          } catch (error) {
            if ((error as NodeJS.ErrnoException).code === 'ENOENT') return false;
            throw error;
          }
          const opened = traceInputs(log, root);
          if (!opened.has(check.file)) return false;
          const indexed = paths ??= tracked(root);
          const latest = [...opened].filter(path => indexed.has(path)).sort();
          const known = [...new Set([...(readEntry(root, check)?.known ?? []), ...latest])].sort();
          const entry: Entry = {file: check.file, source, latest, known};
          const dir = directory(root);
          mkdirSync(dir, {recursive: true, mode: 0o700});
          const pending = mkdtempSync(join(dir, '.write-'));
          try {
            const file = join(pending, 'entry');
            writeFileSync(file, JSON.stringify(entry), {mode: 0o600});
            renameSync(file, entryPath(root, check));
          } finally {
            rmSync(pending, {recursive: true, force: true});
          }
          return true;
        } finally {
          rmSync(temporary, {recursive: true, force: true});
          temporary = undefined;
        }
      },
    };
  };
}

function implicitInput(check: Check, path: string) {
  return path === 'desktop/package.json'
    || (/^desktop\/tsconfig[^/]*\.json$/.test(path) && check.tier === 'unit')
    || ((path === 'tooling/verification/result-tests.ts' || path === 'tooling/driver/metric.mjs') &&
      (check.tier === 'unit' || check.tier === 'native'));
}

export interface ObservationAudit {
  platform: NodeJS.Platform;
  available: boolean;
  observed: string[];
  unobserved: string[];
  violations: string[];
}

export function auditObservations(root: string, catalog: Catalog): ObservationAudit {
  root = realpathSync(root);
  const observed: string[] = [];
  const unobserved: string[] = [];
  const violations: string[] = [];
  let paths: Set<string> | undefined;
  for (const check of catalog.checks) {
    if (!eligible(check) || !inputPath(check.file)) continue;
    const entry = readEntry(root, check);
    if (entry && entry.source === fingerprint(join(root, check.file))) {
      observed.push(check.id);
      paths ??= tracked(root);
      for (const path of entry.latest) {
        if (paths.has(path) && !implicitInput(check, path) && !consumersOf(catalog.graph, path).has(check.file)) {
          violations.push(`${check.id}: undeclared tracked input ${JSON.stringify(path)}`);
        }
      }
    } else {
      unobserved.push(check.id);
    }
  }
  return {platform: process.platform, available: tracingAvailable(), observed: observed.sort(), unobserved: unobserved.sort(), violations: violations.sort()};
}

export function applyObservations(root: string, catalog: Catalog, paths: readonly string[]): Check[] {
  const changed = new Set(paths.filter(inputPath));
  if (!changed.size) return [];
  root = realpathSync(root);
  return catalog.checks.filter(check => check.tier !== 'static' && readEntry(root, check)?.known.some(path => changed.has(path)));
}
