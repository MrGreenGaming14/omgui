import assert from 'node:assert/strict';
import {test} from 'node:test';
import {registerBrowserTerminals} from './terminalActions';

if (process.platform === 'linux') test('a stale project cannot prompt for a shell in the new project', async () => {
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
  await assert.rejects(start('Orchard'), /Project changed/);
  assert.deepEqual(prompts, []);
  assert.deepEqual(await start('Station'), {state: 'cancelled', output: '', truncated: false});
  assert.deepEqual(prompts, ['/tmp']);
});
