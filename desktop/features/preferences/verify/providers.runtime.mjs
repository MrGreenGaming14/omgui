import assert from 'node:assert/strict';
import {once} from 'node:events';
import {join} from 'node:path';
import {renderer} from '../../../../tooling/driver/isolation.mjs';
import {clickButton, expectPage, mouseClick, screenshot} from '../../../../tooling/driver/ui.mjs';

async function exerciseSandboxProviders(window, dialog) {
  const {webContents: contents} = window;
  await once(contents, 'did-finish-load');
  assert.equal(contents.getURL(), renderer.href);
  window.setContentSize(1280, 800);
  window.focus();
  contents.focus();
  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'Sandbox', 'menu');
  const snapshot = () => contents.executeJavaScript('window.omgui.sandboxSnapshot(false)');
  const before = await snapshot();
  assert.equal(before.isolationBackend, 'git worktree', 'the isolated PATH has no ovnfs');
  for (const [kind, missing] of [['docker', /Docker is not installed/], ['vm', /qemu-system-x86_64/], ['firecracker', /Firecracker is not installed|needs a Linux x86-64 host/]]) {
    const status = before.statuses.find(row => row.kind === kind);
    assert.equal(status?.availability, 'unavailable', `${kind} is not installed in the isolated PATH`);
    assert.match(status.detail, missing);
    await expectPage(contents, `the ${kind} unavailability reason on the Sandbox tile`, (_, detail) =>
      document.querySelector('[aria-label="Sandbox"]')?.innerText.includes(detail), status.detail);
  }
  assert.deepEqual(before.runs, []);
  const disk = join(process.env.OMGUI_SMOKE_ROOT, 'sample guest disk.raw');
  const diskPoint = await expectPage(contents, 'the QEMU disk input', ({point}) =>
    point(document.querySelector('[aria-label="Sandbox"] input[name="vmDisk"]')));
  mouseClick(contents, diskPoint);
  await expectPage(contents, 'focus in the QEMU disk input', () =>
    document.activeElement === document.querySelector('[aria-label="Sandbox"] input[name="vmDisk"]'));
  await contents.insertText(disk);
  await expectPage(contents, 'the typed QEMU disk path', (_, path) =>
    document.querySelector('[aria-label="Sandbox"] input[name="vmDisk"]')?.value === path, disk);

  const reviews = [];
  let accept = false;
  const original = dialog.showMessageBox;
  dialog.showMessageBox = async (_parent, options) => {
    assert.equal(options.title, 'Review sandbox settings');
    assert.ok(options.detail.split('\n').includes(`QEMU disk: ${disk}`), options.detail);
    assert.ok(options.detail.includes('Virtual machine network access: no'));
    reviews.push(options);
    const response = options.buttons.indexOf(accept ? 'Save settings' : 'Cancel');
    assert.notEqual(response, -1);
    return {response, checkboxChecked: false};
  };
  try {
    await clickButton(contents, 'Save sandbox settings');
    await expectPage(contents, 'the rejected sandbox save', () => document.body.innerText.includes('Sandbox settings were not saved.'));
    assert.equal((await snapshot()).settings.vmDisk, '', 'a declined dialog must not persist a guest path');
    accept = true;
    await clickButton(contents, 'Save sandbox settings');
    await expectPage(contents, 'the confirmed sandbox save', () => document.body.innerText.includes('Sandbox settings saved.'));
  } finally {
    dialog.showMessageBox = original;
  }
  assert.equal(reviews.length, 2);
  assert.equal((await snapshot()).settings.vmDisk, disk);
  await clickButton(contents, 'Check again');
  await expectPage(contents, 'the completed provider recheck', () => document.body.innerText.includes('Sandbox status checked.'));
  const after = await snapshot();
  assert.equal(after.settings.vmDisk, disk);
  assert.equal(after.statuses.find(row => row.kind === 'vm')?.availability, 'unavailable');
  assert.deepEqual(after.runs, [], 'settings and rechecks start no workers');
  await screenshot(contents, 'sandbox-providers');
}

export async function run({window, electron: {dialog}}) {
  return exerciseSandboxProviders(window, dialog);
}
