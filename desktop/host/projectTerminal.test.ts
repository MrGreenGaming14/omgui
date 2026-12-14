import assert from 'node:assert/strict';
import {EventEmitter, once} from 'node:events';
import {mkdir, mkdtemp, readFile, realpath, rename, rm, symlink, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test, type TestContext} from 'node:test';
import {setTimeout as delay} from 'node:timers/promises';
import {ProjectTerminalHost} from './projectTerminal';

const linux = {skip: process.platform !== 'linux'};
const owner = 5;
const harbor = 'harbor-chat';
const ferry = 'ferry-chat';
const allow = async () => true;

async function fixture(t: TestContext, twoRoots = false) {
  const created = await mkdtemp(join(tmpdir(), 'omgui-terminal-'));
  const host = new ProjectTerminalHost();
  t.after(async () => {
    host.closeWindow(owner);
    await rm(created, {recursive: true, force: true});
  });
  const dir = await realpath(created);
  const roots = {harbor: dir, ferry: join(dir, 'Ferry project')};
  if (twoRoots) {
    roots.harbor = join(dir, 'Harbor project');
    await Promise.all([mkdir(roots.harbor), mkdir(roots.ferry)]);
  }
  return {host, dir, roots};
}

async function waitForOutput(host: ProjectTerminalHost, session: string, handle: string, expected: RegExp) {
  const until = Date.now() + 2500;
  let all = '';
  do {
    const next = host.read(owner, session, handle);
    all += next.output;
    if (expected.test(all)) return all;
    if (next.state !== 'running') break;
    await delay(10);
  } while (Date.now() < until);
  assert.match(all, expected);
  return all;
}

// Use the system shell and real filesystem; output can't come from a renderer preview.
test('each explicitly started terminal stays in its own project, and cwd survives submissions', linux, async t => {
  const {host, roots} = await fixture(t, true);
  for (const [root, time] of [[roots.harbor, '07:30'], [roots.ferry, '09:15']]) {
    await mkdir(join(root, 'docs'));
    await writeFile(join(root, 'docs', 'departures.txt'), `Dock opens at ${time}.\n`);
  }
  const first = await host.start(owner, harbor, 'first', () => roots.harbor, async root => {
    assert.equal(root, roots.harbor);
    return true;
  });
  assert.equal(first.state, 'running');
  await host.submit(owner, harbor, 'first', 'cat docs/departures.txt');
  assert.doesNotMatch(await waitForOutput(host, harbor, 'first', /Dock opens at 07:30/), /09:15/);
  await host.submit(owner, harbor, 'first', 'cd docs');
  await host.submit(owner, harbor, 'first', 'cat departures.txt');
  await waitForOutput(host, harbor, 'first', /Dock opens at 07:30/);

  host.stop(owner, harbor, 'first');
  assert.throws(() => host.read(owner, harbor, 'first'), /not open/);
  assert.equal((await host.start(owner, ferry, 'second', () => roots.ferry, allow)).state, 'running');
  await host.submit(owner, ferry, 'second', 'cat docs/departures.txt');
  assert.doesNotMatch(await waitForOutput(host, ferry, 'second', /Dock opens at 09:15/), /07:30/);
});

test('start requires explicit consent, including while a valid project is awaiting confirmation', linux, async t => {
  const {host, roots} = await fixture(t);
  const requested = new EventEmitter();
  const decline = new AbortController();
  t.after(() => decline.abort());
  const waiting = once(requested, 'shown');
  const pending = host.start(owner, harbor, 'first', () => roots.harbor, async () => {
    const choice = once(decline.signal, 'abort');
    requested.emit('shown');
    await choice;
    return false;
  });
  await waiting;
  assert.throws(() => host.read(owner, harbor, 'first'), /not open/);
  await assert.rejects(host.submit(owner, harbor, 'first', 'cat docs/departures.txt'), /not open/);
  decline.abort();
  assert.equal((await pending).state, 'cancelled');
  assert.throws(() => host.read(owner, harbor, 'first'), /not open/);
});

test('the shell does not inherit startup hooks from the desktop environment', linux, async t => {
  const {host, dir, roots} = await fixture(t);
  const startup = join(dir, 'startup.sh');
  await writeFile(startup, 'echo startup-hook-ran\n');
  const savedEnv = process.env.ENV;
  const savedBashEnv = process.env.BASH_ENV;
  process.env.ENV = startup;
  process.env.BASH_ENV = startup;
  try { await host.start(owner, harbor, 'first', () => roots.harbor, allow); }
  finally {
    if (savedEnv === undefined) delete process.env.ENV;
    else process.env.ENV = savedEnv;
    if (savedBashEnv === undefined) delete process.env.BASH_ENV;
    else process.env.BASH_ENV = savedBashEnv;
  }
  await host.submit(owner, harbor, 'first', 'echo "startup-${ENV:+inherited}${BASH_ENV:+inherited}-checked"');
  const output = await waitForOutput(host, harbor, 'first', /startup--checked/);
  assert.doesNotMatch(output, /startup-hook-ran/);
});

test('cancelling a pending confirmation discards late consent without cancelling a replacement', linux, async t => {
  const {host, roots} = await fixture(t, true);
  const requested = new EventEmitter();
  const consent = new EventEmitter();
  const waiting = once(requested, 'shown');
  const lateConsent = once(consent, 'approve');
  const old = host.start(owner, harbor, 'old', () => roots.harbor, async (_root, signal) => {
    requested.emit('shown', signal);
    await lateConsent;
    return true;
  });
  t.after(() => { consent.emit('approve'); });
  const [signal] = await waiting as [AbortSignal];
  host.stop(owner, harbor, 'old');
  assert.equal(signal.aborted, true);
  assert.equal((await old).state, 'cancelled');
  assert.equal((await host.start(owner, ferry, 'new', () => roots.ferry, allow)).state, 'running');
  consent.emit('approve');
  await lateConsent;
  host.stop(owner, harbor, 'old');
  assert.throws(() => host.read(owner, harbor, 'old'), /not open/);
  assert.equal(host.read(owner, ferry, 'new').state, 'running');
});

test('window loss cancels root lookup before the native confirmation can open', linux, async () => {
  const host = new ProjectTerminalHost();
  const lookup = new AbortController();
  const pending = host.start(owner, harbor, 'old', async () => {
    await once(lookup.signal, 'abort');
    return '/unused';
  }, async () => assert.fail('a closed requester must not reach confirmation'));
  host.closeWindow(owner);
  lookup.abort();
  assert.equal((await pending).state, 'cancelled');
});

test('terminal capabilities cannot be read, fed, or closed by another window, chat, or handle', linux, async t => {
  const {host, roots} = await fixture(t);
  await host.start(owner, harbor, 'first', () => roots.harbor, allow);
  const wrong: [number, string, string][] = [[owner + 1, harbor, 'first'], [owner, ferry, 'first'], [owner, harbor, 'another']];
  for (const args of wrong) {
    assert.throws(() => host.read(...args), /not open/);
    await assert.rejects(host.submit(...args, 'echo unauthorized-command'), /not open/);
    host.stop(...args);
  }
  host.closeWindow(owner + 1);
  await assert.rejects(host.submit(owner, harbor, 'first', 'echo pasted-command\necho second-command'), /Run one line/);
  await host.submit(owner, harbor, 'first', 'echo still-running');
  const output = await waitForOutput(host, harbor, 'first', /^still-running$/m);
  assert.doesNotMatch(output, /unauthorized-command|pasted-command|second-command/);
});

test('unavailable or replaced directories fail rather than opening at a different path', linux, async t => {
  const {host, dir, roots} = await fixture(t, true);
  const file = join(dir, 'file');
  await writeFile(file, '');
  await mkdir(join(roots.ferry, 'docs'));
  const noDialog = async () => assert.fail('do not request consent for an unavailable directory');
  for (const invalid of ['.', join(dir, 'missing'), file]) {
    await assert.rejects(host.start(owner, harbor, 'invalid', () => invalid, noDialog), /directory is unavailable/);
  }
  const link = join(dir, 'linked');
  await symlink(roots.ferry, link, 'dir');
  for (const invalid of [link, join(link, 'docs')]) {
    await assert.rejects(host.start(owner, harbor, 'linked', () => invalid, noDialog), /directory is unavailable/);
  }
  await assert.rejects(host.start(owner, harbor, 'replaced', () => roots.harbor, async () => {
    await rename(roots.harbor, join(dir, 'original'));
    await rename(roots.ferry, roots.harbor);
    return true;
  }), /directory is unavailable/);
  assert.throws(() => host.read(owner, harbor, 'replaced'), /not open/);
});

test('closing a window terminates both its running shell and its child process', linux, async t => {
  const {host, roots} = await fixture(t);
  await host.start(owner, harbor, 'first', () => roots.harbor, allow);
  const pids = /terminal-pids=(\d+),(\d+)\n/;
  await host.submit(owner, harbor, 'first', 'sleep 10 & child=$!; echo "terminal-pids=$$,$child"; wait "$child"');
  const output = await waitForOutput(host, harbor, 'first', pids);
  const [, shell, child] = pids.exec(output)!.map(Number);
  const live = async (pid: number) => {
    try {
      // An orphaned zombie has already exited even when the container's PID 1 has not reaped it.
      const stat = await readFile(`/proc/${pid}/stat`, 'utf8');
      return stat[stat.lastIndexOf(')') + 2] !== 'Z';
    } catch (error) {
      // A process can disappear before open (ENOENT) or between open and read (ESRCH).
      const {code} = error as NodeJS.ErrnoException;
      if (code === 'ENOENT' || code === 'ESRCH') return false;
      throw error;
    }
  };
  const remaining = new Set([shell, child]);
  t.after(async () => {
    for (const pid of remaining) {
      if (!await live(pid)) continue;
      try { process.kill(pid, 'SIGKILL'); }
      catch (error) { if ((error as NodeJS.ErrnoException).code !== 'ESRCH') throw error; }
    }
  });

  host.closeWindow(owner);
  const until = Date.now() + 1000;
  while (remaining.size) {
    for (const pid of remaining) if (!await live(pid)) remaining.delete(pid);
    if (!remaining.size) return;
    assert.ok(Date.now() < until, `closed window left running processes: ${[...remaining].join(', ')}`);
    await delay(10);
  }
});

test('a platform without pinned cwd support cannot start an unpinned shell', {skip: process.platform === 'linux'}, async () => {
  const host = new ProjectTerminalHost();
  await assert.rejects(host.start(owner, harbor, 'first', () => assert.fail('unexpected root lookup'), allow),
    /unavailable on this platform/);
});
