import assert from 'node:assert/strict';
import {test} from 'node:test';
import {projectGrants} from './projectGrants';

test('Configs and Agent Definitions keep independent folder grants in the same window', () => {
  const {grant, projectPath, lastFolder} = projectGrants();
  const window = {};
  const configs = grant(window, '/work/configs');
  const agents = grant(window, '/work/agents');
  assert.equal(projectPath(window, configs.token), '/work/configs');
  assert.equal(projectPath(window, agents.token), '/work/agents');
  assert.equal(lastFolder(window), '/work/agents');
  assert.throws(() => projectPath({}, configs.token), /Choose the project folder again/);
});
