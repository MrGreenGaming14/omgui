import assert from 'node:assert/strict';
import {test} from 'node:test';
import {registerBrowserTerminals} from './terminalActions';

test('browser terminals reject unsupported hosts and stale projects before prompting for a shell', async () => {
  const client = {};
  let start!: (project: string) => Promise<unknown>;
  const prompts: string[] = [];
  registerBrowserTerminals((request, run) => {
    if (request.channel === 'omgui:terminalStart') {
      start = async project => run(client, ...request.parse(['chat', '00000000-0000-4000-8000-000000000001', project]));
    }
  }, async (_, selected) => {
    if (selected !== undefined && selected !== 'Station') throw new Error('Project changed');
    return '/tmp';
  }, async folder => {
    prompts.push(folder);
    return false;
  });
  if (process.platform !== 'linux') {
    await assert.rejects(start('Station'), /unavailable on this platform/);
    assert.deepEqual(prompts, []);
    return;
  }
  await assert.rejects(start('Orchard'), /Project changed/);
  assert.deepEqual(prompts, []);
  assert.deepEqual(await start('Station'), {state: 'cancelled', output: '', truncated: false});
  assert.deepEqual(prompts, ['/tmp']);
});
