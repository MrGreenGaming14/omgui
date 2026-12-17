import assert from 'node:assert/strict';
import {EventEmitter, once} from 'node:events';
import {mkdir, mkdtemp, realpath, rename, rm, symlink, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test, type TestContext} from 'node:test';
import {setTimeout as delay} from 'node:timers/promises';
import {ProjectTerminalHost} from './projectTerminal';

const linux = process.platform === 'linux';
const owner = {};
const harbor = 'harbor-chat';
const ferry = 'ferry-chat';
const allow = async () => true;

async function fixture(t: TestContext) {
  const created = await mkdtemp(join(tmpdir(), 'omgui-terminal-'));
  t.after(() => rm(created, {recursive: true, force: true}));
  const dir = await realpath(created);
  const host = new ProjectTerminalHost();
  t.after(() => host.closeWindow(owner));
  const roots = {harbor: join(dir, 'Harbor project'), ferry: join(dir, 'Ferry project')};
  for (const [root, time] of [[roots.harbor, '07:30'], [roots.ferry, '09:15']]) {
    await mkdir(join(root, 'docs'), {recursive: true});
    await writeFile(join(root, 'docs', 'departures.txt'), `Dock opens at ${time}.\n`);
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

if (linux) test('each explicitly started terminal stays in its own project, and cwd survives submissions', async t => {
  const {host, roots} = await fixture(t);
  const first = await host.start({owner, session: harbor, handle: 'first', resolveRoot: () => roots.harbor, confirm: async root => {
    assert.equal(root, roots.harbor);
    return true;
  }});
  assert.equal(first.state, 'running');
  await host.submit(owner, harbor, 'first', 'cat docs/departures.txt');
  assert.doesNotMatch(await waitForOutput(host, harbor, 'first', /Dock opens at 07:30/), /09:15/);
  await host.submit(owner, harbor, 'first', 'cd docs');
  await host.submit(owner, harbor, 'first', 'cat departures.txt');
  await waitForOutput(host, harbor, 'first', /Dock opens at 07:30/);

  host.stop(owner, harbor, 'first');
  assert.throws(() => host.read(owner, harbor, 'first'), /not open/);
  assert.equal((await host.start({owner, session: ferry, handle: 'second', resolveRoot: () => roots.ferry, confirm: allow})).state, 'running');
  await host.submit(owner, ferry, 'second', 'cat docs/departures.txt');
  assert.doesNotMatch(await waitForOutput(host, ferry, 'second', /Dock opens at 09:15/), /07:30/);
});

if (linux) test('start requires explicit consent, including while a valid project is awaiting confirmation', async t => {
  const {host, roots} = await fixture(t);
  const requested = new EventEmitter();
  const decline = new AbortController();
  const waiting = once(requested, 'shown');
  const pending = host.start({owner, session: harbor, handle: 'first', resolveRoot: () => roots.harbor, confirm: async () => {
    const choice = once(decline.signal, 'abort');
    requested.emit('shown');
    await choice;
    return false;
  }});
  await waiting;
  assert.throws(() => host.read(owner, harbor, 'first'), /not open/);
  await assert.rejects(host.submit(owner, harbor, 'first', 'cat docs/departures.txt'), /not open/);
  decline.abort();
  assert.equal((await pending).state, 'cancelled');
  assert.throws(() => host.read(owner, harbor, 'first'), /not open/);
});

if (linux) test('the shell does not inherit startup hooks from the desktop environment', async t => {
  const {host, dir, roots} = await fixture(t);
  const startup = join(dir, 'startup.sh');
  await writeFile(startup, 'echo startup-hook-ran\n');
  const savedEnv = process.env.ENV;
  const savedBashEnv = process.env.BASH_ENV;
  process.env.ENV = startup;
  process.env.BASH_ENV = startup;
  try { await host.start({owner, session: harbor, handle: 'first', resolveRoot: () => roots.harbor, confirm: allow}); }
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

if (linux) test('cancelling a pending confirmation discards late consent without cancelling a replacement', async t => {
  const {host, roots} = await fixture(t);
  const requested = new EventEmitter();
  const lateConsent = new AbortController();
  const waiting = once(requested, 'shown');
  const old = host.start({owner, session: harbor, handle: 'old', resolveRoot: () => roots.harbor, confirm: async (_root, signal) => {
    const choice = once(lateConsent.signal, 'abort');
    requested.emit('shown', signal);
    await choice;
    return true;
  }});
  t.after(() => lateConsent.abort());
  const [signal] = await waiting as [AbortSignal];
  host.stop(owner, harbor, 'old');
  assert.equal(signal.aborted, true);
  assert.equal((await old).state, 'cancelled');
  assert.equal((await host.start({owner, session: ferry, handle: 'new', resolveRoot: () => roots.ferry, confirm: allow})).state, 'running');
  lateConsent.abort();
  host.stop(owner, harbor, 'old');
  await host.submit(owner, ferry, 'new', 'cat docs/departures.txt');
  await waitForOutput(host, ferry, 'new', /Dock opens at 09:15/);
});

if (linux) test('window loss cancels root lookup before the native confirmation can open', async t => {
  const {host, roots} = await fixture(t);
  const lookup = new AbortController();
  const pending = host.start({owner, session: harbor, handle: 'old', resolveRoot: async () => {
    await once(lookup.signal, 'abort');
    return roots.harbor;
  }, confirm: async () => assert.fail('a closed requester must not reach confirmation')});
  host.closeWindow(owner);
  lookup.abort();
  assert.equal((await pending).state, 'cancelled');
});

if (linux) test('terminal capabilities cannot be read, fed, or closed by another window, chat, or handle', async t => {
  const {host, roots} = await fixture(t);
  await host.start({owner, session: harbor, handle: 'first', resolveRoot: () => roots.harbor, confirm: allow});
  const other = {};
  const wrong: [object, string, string][] = [[other, harbor, 'first'], [owner, ferry, 'first'], [owner, harbor, 'another']];
  for (const args of wrong) {
    assert.throws(() => host.read(...args), /not open/);
    await assert.rejects(host.submit(...args, 'echo unauthorized-command'), /not open/);
    host.stop(...args);
  }
  host.closeWindow(other);
  for (const newline of ['\n', '\r', '\r\n', '\u2028', '\u2029', '\0']) {
    await assert.rejects(host.submit(owner, harbor, 'first', `echo pasted-command${newline}echo second-command`), /Run one line/);
  }
  await host.submit(owner, harbor, 'first', 'cat docs/departures.txt');
  const output = await waitForOutput(host, harbor, 'first', /Dock opens at 07:30/);
  assert.doesNotMatch(output, /unauthorized-command|pasted-command|second-command/);
});

if (linux) test('unavailable or replaced directories fail rather than opening at a different path', async t => {
  const {host, dir, roots} = await fixture(t);
  const noDialog = async () => assert.fail('do not request consent for an unavailable directory');
  for (const invalid of ['.', join(dir, 'missing'), join(roots.harbor, 'docs', 'departures.txt')]) {
    await assert.rejects(host.start({owner, session: harbor, handle: 'invalid', resolveRoot: () => invalid, confirm: noDialog}), /directory is unavailable/);
  }
  const link = join(dir, 'linked');
  await symlink(roots.ferry, link, 'dir');
  for (const invalid of [link, join(link, 'docs')]) {
    await assert.rejects(host.start({owner, session: harbor, handle: 'linked', resolveRoot: () => invalid, confirm: noDialog}), /directory is unavailable/);
  }
  await assert.rejects(host.start({owner, session: harbor, handle: 'replaced', resolveRoot: () => roots.harbor, confirm: async () => {
    await rename(roots.harbor, join(dir, 'original'));
    await rename(roots.ferry, roots.harbor);
    return true;
  }}), /directory is unavailable/);
  assert.throws(() => host.read(owner, harbor, 'replaced'), /not open/);
});

if (linux) test('closing a window terminates its running shell rather than only hiding output', async t => {
  const {host, roots} = await fixture(t);
  await host.start({owner, session: harbor, handle: 'first', resolveRoot: () => roots.harbor, confirm: allow});
  await host.submit(owner, harbor, 'first', 'echo "shell-pid=$$"; sleep 60');
  const output = await waitForOutput(host, harbor, 'first', /shell-pid=\d+/);
  const pid = Number(/shell-pid=(\d+)/.exec(output)![1]);
  host.closeWindow(owner);
  const until = Date.now() + 1000;
  do {
    try { process.kill(pid, 0); } catch (error) {
      assert.equal((error as NodeJS.ErrnoException).code, 'ESRCH');
      return;
    }
    await delay(10);
  } while (Date.now() < until);
  assert.fail('the closed window still owns a live shell');
});

if (!linux) test('a platform without pinned cwd support cannot start an unpinned shell', async () => {
  const host = new ProjectTerminalHost();
  await assert.rejects(host.start({owner, session: harbor, handle: 'first', resolveRoot: () => assert.fail('unexpected root lookup'), confirm: allow}),
    /unavailable on this platform/);
});
