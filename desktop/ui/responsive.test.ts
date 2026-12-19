import assert from 'node:assert/strict';
import {test} from 'node:test';
import {compactQuery, isMobileBrowser} from './responsive';

test('narrow windows compact on both hosts but only browser includes landscape phones', () => {
  const desktop = compactQuery('desktop');
  const browser = compactQuery('browser');
  assert.match(desktop, /width < 52rem/);
  assert.doesNotMatch(desktop, /pointer: coarse/);
  assert.ok(browser.includes(desktop));
  assert.match(browser, /pointer: coarse/);
});

test('mobile controls require both a matching viewport and the browser host', () => {
  assert.equal(isMobileBrowser(true, 'desktop'), false);
  assert.equal(isMobileBrowser(true, 'browser'), true);
  assert.equal(isMobileBrowser(false, 'browser'), false);
});
