import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {BrowserWindow} from 'electron';
import {registerFiles} from './wiring';

test('a chat moved to another project cannot suggest files from its new folder', async () => {
  let search!: (project: string) => Promise<unknown>;
  registerFiles((request, run) => {
    if (request.channel === 'omgui:searchProjectFiles') {
      search = async project => run({} as BrowserWindow, ...request.parse(['chat', 'report', project]));
    }
  }, {
    projectFiles: async () => assert.fail('unexpected file read'),
    searchProjectFiles: async () => JSON.stringify({status: 'complete', paths: ['report.txt']}),
  }, async (_, selected, protectData) => {
    if (!protectData || (selected !== undefined && selected !== 'Station')) throw new Error('Unavailable');
    return '/station';
  });
  assert.deepEqual(await search('Orchard'), {status: 'unavailable'});
  assert.deepEqual(await search('Station'), {status: 'complete', paths: ['report.txt']});
});
