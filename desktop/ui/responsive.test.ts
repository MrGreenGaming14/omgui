import assert from 'node:assert/strict';
import {test} from 'node:test';
import {compactQuery, isMobileWeb} from './responsive';

test('narrow windows compact on both hosts but only web includes landscape phones', () => {
  const desktop = compactQuery('desktop');
  const web = compactQuery('web');
  assert.match(desktop, /width < 52rem/);
  assert.doesNotMatch(desktop, /pointer: coarse/);
  assert.ok(web.includes(desktop));
  assert.match(web, /pointer: coarse/);
});

test('mobile controls require both a matching viewport and the web host', () => {
  assert.equal(isMobileWeb(true, 'desktop'), false);
  assert.equal(isMobileWeb(true, 'web'), true);
  assert.equal(isMobileWeb(false, 'web'), false);
});
