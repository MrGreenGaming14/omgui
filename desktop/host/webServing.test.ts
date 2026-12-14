import assert from 'node:assert/strict';
import {existsSync} from 'node:fs';
import {lstat, mkdir, mkdtemp, readdir, readFile, rm, symlink, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {test, type TestContext} from 'node:test';
import {setTimeout as sleep} from 'node:timers/promises';
import {WEB_APP_FLAG, WebServing} from './webServing';

const origin = 'https://studio.example.ts.net';

/** A runtime whose start can be held open or made to fail, like Tailscale that isn't ready yet. */
function runtime() {
  let url: string | null = null;
  const fake = {
    calls: [] as boolean[],
    failure: null as Error | null,
    hold: null as Promise<void> | null,
    state: () => ({url, devices: []}),
    async setEnabled(enabled: boolean) {
      fake.calls.push(enabled);
      if (enabled && !url) {
        await fake.hold;
        if (fake.failure) throw fake.failure;
        url = origin;
      }
      if (!enabled) url = null;
      return fake.state();
    },
  };
  return fake;
}

async function folder(t: TestContext) {
  const dir = await mkdtemp(join(tmpdir(), 'omgui-web-serving-'));
  t.after(() => rm(dir, {recursive: true, force: true}));
  return dir;
}

async function until(check: () => boolean | Promise<boolean>) {
  for (let tries = 0; tries < 400; tries++) {
    if (await check()) return;
    await sleep(5);
  }
  assert.fail('timed out');
}

const noop = () => {};

test('only an explicit choice serves; it survives reopening the same data folder and Off clears it', async t => {
  const dir = await folder(t);
  // Browsers paired by an earlier version must not turn serving on by themselves.
  const grants = JSON.stringify([{id: 'old', origin, expires: Date.now() + 60_000}]);
  await writeFile(join(dir, 'web-browsers.json'), grants);

  const fresh = runtime();
  const first = new WebServing(fresh, dir, noop);
  first.restore();
  assert.deepEqual(await first.state(), {url: null, devices: [], desired: false, status: 'off', error: null});
  assert.deepEqual((await first.setEnabled(true)), {url: origin, devices: [], desired: true, status: 'on', error: null});
  assert.ok(existsSync(join(dir, WEB_APP_FLAG)));
  await first.shutdown();
  assert.equal(fresh.state().url, null);
  assert.ok(existsSync(join(dir, WEB_APP_FLAG)), 'quitting keeps the choice');

  const relaunched = runtime();
  const second = new WebServing(relaunched, dir, noop);
  second.restore();
  await until(async () => (await second.state()).status === 'on');
  assert.equal((await second.setEnabled(false)).status, 'off');
  assert.ok(!existsSync(join(dir, WEB_APP_FLAG)));
  await second.shutdown();

  const third = runtime();
  const off = new WebServing(third, dir, noop);
  off.restore();
  await off.shutdown();
  assert.ok(!third.calls.includes(true));
  assert.equal(await readFile(join(dir, 'web-browsers.json'), 'utf8'), grants);
});

test('a failed start keeps the choice on and retries until serving works', async t => {
  const dir = await folder(t);
  const web = runtime();
  web.failure = new Error("Built-in Tailscale isn't connected; sign in from Peers to serve the web app");
  const serving = new WebServing(web, dir, noop, [5]);
  t.after(() => serving.shutdown());
  const failed = await serving.setEnabled(true);
  assert.equal(failed.desired, true);
  assert.equal(failed.url, null);
  assert.equal(failed.error, web.failure.message);
  assert.ok(existsSync(join(dir, WEB_APP_FLAG)), 'the choice is saved even though serving failed');
  await until(() => web.calls.length >= 3);
  web.failure = null;
  await until(async () => (await serving.state()).status === 'on');
  assert.equal((await serving.state()).error, null);
});

test('Off overtakes a pending or slow start and stops later retries', async t => {
  const dir = await folder(t);
  const web = runtime();
  const serving = new WebServing(web, dir, noop, [5]);
  t.after(() => serving.shutdown());

  // Queued On replaced before it runs never starts.
  const skipped = serving.setEnabled(true);
  await serving.setEnabled(false);
  await skipped;
  assert.deepEqual(web.calls, [false]);

  // On still starting when Off arrives ends stopped, with no saved choice.
  let release!: () => void;
  web.hold = new Promise(resolve => { release = resolve; });
  const slow = serving.setEnabled(true);
  await until(() => web.calls.at(-1) === true);
  const stopping = serving.setEnabled(false);
  assert.equal((await serving.state()).desired, false);
  release();
  await slow;
  assert.deepEqual(await stopping, {url: null, devices: [], desired: false, status: 'off', error: null});
  assert.equal(web.calls.at(-1), false);
  assert.ok(!existsSync(join(dir, WEB_APP_FLAG)));

  // A retry already scheduled never starts after Off.
  web.hold = null;
  web.failure = new Error('not ready');
  await serving.setEnabled(true);
  await serving.setEnabled(false);
  const calls = web.calls.length;
  web.failure = null;
  await sleep(30);
  assert.equal(web.calls.length, calls);
  assert.equal(web.state().url, null);
});

test('Tailscale changes pause serving without changing the choice and resume only when still on', async t => {
  const dir = await folder(t);
  const web = runtime();
  const serving = new WebServing(web, dir, noop, [5]);
  t.after(() => serving.shutdown());
  await serving.setEnabled(true);
  await serving.pauseFor(async () => {
    const paused = await serving.state();
    assert.equal(paused.url, null);
    assert.equal(paused.status, 'paused');
  });
  assert.ok(existsSync(join(dir, WEB_APP_FLAG)));
  await until(async () => (await serving.state()).status === 'on');

  await serving.setEnabled(false);
  const calls = web.calls.length;
  await serving.pauseFor(async () => {});
  await sleep(30);
  assert.deepEqual(web.calls.slice(calls), [false]);
  assert.equal((await serving.state()).status, 'off');
});

test('an unreadable or unsavable choice stays off and serves nothing', async t => {
  const dir = await folder(t);
  await mkdir(join(dir, WEB_APP_FLAG));
  const web = runtime();
  const serving = new WebServing(web, dir, noop);
  serving.restore();
  const unreadable = await serving.state();
  assert.equal(unreadable.desired, false);
  assert.match(unreadable.error ?? '', /Couldn't read the saved Web app setting/);

  const refused = await serving.setEnabled(true);
  assert.equal(refused.desired, false);
  assert.equal(refused.status, 'off');
  assert.match(refused.error ?? '', /Couldn't save the Web app setting/);
  await serving.shutdown();
  assert.ok(!web.calls.includes(true));
  assert.deepEqual(await readdir(dir), [WEB_APP_FLAG], 'no temporary marker is left behind');
});

test('turning on replaces a symlinked marker without writing through it', {skip: process.platform === 'win32'}, async t => {
  const dir = await folder(t);
  const elsewhere = await folder(t);
  const target = join(elsewhere, 'precious');
  await writeFile(target, 'keep me');
  await symlink(target, join(dir, WEB_APP_FLAG));

  const web = runtime();
  const serving = new WebServing(web, dir, noop);
  t.after(() => serving.shutdown());
  assert.equal((await serving.state()).desired, false, 'a symlink is not a saved choice');
  assert.equal((await serving.setEnabled(true)).status, 'on');
  assert.equal(await readFile(target, 'utf8'), 'keep me');
  assert.ok((await lstat(join(dir, WEB_APP_FLAG))).isFile());

  // The marker that replaced the symlink restores on the next launch.
  const reopened = new WebServing(runtime(), dir, noop);
  t.after(() => reopened.shutdown());
  assert.equal((await reopened.state()).desired, true);
});
