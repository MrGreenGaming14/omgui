import assert from 'node:assert/strict';
import {once} from 'node:events';
import {access, realpath} from 'node:fs/promises';
import {dirname, join} from 'node:path';
import {renderer} from '../../../../tooling/driver/isolation.mjs';
import {clickButton, clickTab, expectPage, focusWindow, press, screenshot, wheel} from '../../../../tooling/driver/ui.mjs';

async function exerciseSettingsScroll(window) {
  const {webContents: contents} = window;
  await once(contents, 'did-finish-load');
  assert.equal(contents.getURL(), renderer.href);
  window.setContentSize(1120, 600);
  await focusWindow(window);

  function measure({visible}, selector, labels, edge, scroller, previous) {
    const region = document.querySelector(selector);
    if (!visible(region) || !region.clientHeight) return false;
    const style = getComputedStyle(region);
    if (style.overflowY !== 'auto' && style.overflowY !== 'scroll') return false;
    const box = region.getBoundingClientRect();
    const leftEdge = box.left + region.clientLeft;
    const topEdge = box.top + region.clientTop;
    const rightEdge = leftEdge + region.clientWidth;
    const bottomEdge = topEdge + region.clientHeight;
    const elements = region.querySelectorAll('*');
    const clipped = [];
    for (const label of labels) {
      const marker = Array.from(elements).find(element =>
        !element.childElementCount && element.textContent.trim().startsWith(label));
      if (!marker) return false;
      const rect = marker.getBoundingClientRect();
      if (!visible(marker) || rect.left < leftEdge - 1 || rect.right > rightEdge + 1 ||
          rect.top < topEdge - 1 || rect.bottom > bottomEdge + 1 ||
          !marker.contains(document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2))) clipped.push(label);
    }
    const ids = globalThis.__omguiSmokeScrollerIds ??= {nodes: new WeakMap(), next: 1};
    if (!ids.nodes.has(region)) ids.nodes.set(region, ids.next++);
    const sample = {
      scroller: ids.nodes.get(region), pane: region.closest('[data-pane]')?.dataset.pane ?? null,
      top: region.scrollTop, left: region.scrollLeft, max: region.scrollHeight - region.clientHeight, clipped,
    };
    if (edge && (sample.scroller !== scroller || sample.top === previous ||
      (edge === 'bottom' ? Math.abs(sample.top - sample.max) > 1 : sample.top !== 0))) return false;
    return sample;
  }

  const position = region => expectPage(contents, `${region[0]} loaded`, measure, ...region);
  const atEdge = ({top, max}, edge) => edge === 'bottom' ? Math.abs(top - max) <= 1 : top === 0;
  async function wheelToEdge(region, edge = 'bottom') {
    let before = await position(region);
    assert.ok(before.max >= 80, `${region[0]} needs room to scroll; measured ${JSON.stringify(before)}`);
    const scroll = target => wheel(contents, `${region[0]} to ${target}`, ({point}, selector) => {
      const node = document.querySelector(selector);
      return point(node, ({left, top}) => {
        const x = Math.round(left + node.clientLeft + parseFloat(getComputedStyle(node).paddingLeft) / 2);
        const y = Math.round(top + node.clientTop + node.clientHeight / 2);
        return document.elementFromPoint(x, y) === node && {x, y};
      });
    }, {deltaY: target === 'bottom' ? 4000 : -4000}, {
      args: [region[0]], until: measure, untilArgs: [...region, target, before.scroller, before.top],
    });
    if (atEdge(before, edge)) before = await scroll(edge === 'bottom' ? 'top' : 'bottom');
    return scroll(edge);
  }

  async function record(stage, sample) {
    console.log(`Settings scroll ${stage} (px): ${JSON.stringify(sample)}`);
    if (process.env.OMGUI_SCREENSHOT) {
      await contents.executeJavaScript('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
      await screenshot(contents, `settings-scroll-${stage}`);
    }
    return sample;
  }
  async function atTop(region, stage) {
    const sample = await record(stage, await position(region));
    assert.ok(sample.top === 0 && sample.left === 0 && sample.clipped.length === 0,
      `${stage}: expected (0, 0) with ${region[1].join(' and ')} visible; measured ${JSON.stringify(sample)}`);
    return sample;
  }
  function sameScroller(sample, previous, stage) {
    assert.equal(sample.scroller, previous.scroller, `${stage} must reuse the scroller`);
    assert.equal(sample.pane, previous.pane, `${stage} must stay in the same pane`);
  }

  const settingsRegion = tab => [`dialog[open][aria-label="Settings"] .preferences-shell > .preferences-content[aria-label="${tab}"]`, [tab]];
  const appearanceRegion = settingsRegion('Appearance');
  const interopRegion = settingsRegion('Interop');
  await clickButton(contents, 'Settings', 'nav');
  await clickButton(contents, 'Appearance', 'settings', {until: ({settings}) =>
    Boolean(settings?.querySelector('[aria-label="Appearance"] [role="combobox"]'))});
  const appearance = await record('appearance-bottom', await wheelToEdge(appearanceRegion));
  await clickButton(contents, 'Interop', 'settings', {until: measure, untilArgs: interopRegion});
  const interop = await atTop(interopRegion, 'interop-top');
  sameScroller(interop, appearance, 'Appearance → Interop');
  await record('interop-bottom', await wheelToEdge(interopRegion));
  await clickButton(contents, 'Appearance', 'settings', {until: measure, untilArgs: appearanceRegion});
  const appearanceReturn = await atTop(appearanceRegion, 'appearance-return-top');
  sameScroller(appearanceReturn, appearance, 'Interop → Appearance');
  await press(contents, 'Escape', {in: ({settings}) => settings?.contains(document.activeElement) && document.activeElement,
    until: ({settings}) => !settings});

  const tileRegion = (tile, label, ...markers) =>
    [`[data-pane][data-active-tile="${tile}"] section[aria-label="${label}"]`, [label, ...markers]];
  const harnesses = tileRegion('harnesses', 'Harnesses');
  const peers = tileRegion('peers', 'Peers', 'This node', 'Key:', 'failed: omgui-netd executable not found');
  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'Harnesses', 'menu', {until: (_page, selector) =>
    document.querySelector(selector)?.querySelectorAll('.harness-card').length > 1, untilArgs: [harnesses[0]]});
  const initialHarnesses = await record('harnesses-bottom', await wheelToEdge(harnesses));
  await clickButton(contents, 'Add tile', {pane: 'harnesses'});
  await clickButton(contents, 'Peers', 'menu', {until: ({paneFor}) =>
    Boolean(paneFor('harnesses') && paneFor('harnesses') === paneFor('peers'))});
  const firstPeers = await atTop(peers, 'peers-first-top');
  assert.equal(firstPeers.pane, initialHarnesses.pane, 'Adding Peers must not switch panes');
  assert.notEqual(firstPeers.scroller, initialHarnesses.scroller, 'The two tiles must have separate scrollers');

  const returnedHarnesses = await record('harnesses-return',
    await clickTab(contents, 'harnesses', {until: measure, untilArgs: harnesses}));
  sameScroller(returnedHarnesses, initialHarnesses, 'Harnesses re-entry');
  if (!atEdge(returnedHarnesses, 'bottom')) await record('harnesses-return-bottom', await wheelToEdge(harnesses));
  await clickTab(contents, 'peers', {until: measure, untilArgs: peers});
  const nextPeers = await atTop(peers, 'peers-return-top');
  sameScroller(nextPeers, firstPeers, 'Peers re-entry');

  await record('peers-user-bottom', await wheelToEdge(peers));
  const peersTop = await record('peers-user-top', await wheelToEdge(peers, 'top'));
  assert.deepEqual(peersTop.clipped, [], 'Peers identity clipped after scrolling up');
}

export async function verify({open, electron}) {
  await assert.rejects(access(join(dirname(await realpath(electron)), 'omgui-netd')), {code: 'ENOENT'},
    'Use the unbundled Electron distribution without a sibling omgui-netd');
  await open();
}

export async function run({window}) {
  return exerciseSettingsScroll(window);
}
