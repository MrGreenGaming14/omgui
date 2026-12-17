import assert from 'node:assert/strict';
import {join} from 'node:path';
import {clickAndType, clickButton, expectPage, ready, screenshot} from '../../../../tooling/driver/ui.mjs';

async function exerciseSandboxProviders(window, dialog) {
  const contents = await ready(window);
  await clickButton(contents, 'Add tile', {pane: 'chat'}, {until: ({menu}) => Boolean(menu)});
  await clickButton(contents, 'Sandbox', 'menu', {until: () => Boolean(document.querySelector('[aria-label="Sandbox"]'))});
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
  await clickAndType(contents, '[aria-label="Sandbox"] input[name="vmDisk"]', disk);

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
    await clickButton(contents, 'Save sandbox settings', undefined, {until: () => document.body.innerText.includes('Sandbox settings were not saved.')});
    assert.equal((await snapshot()).settings.vmDisk, '', 'a declined dialog must not persist a guest path');
    accept = true;
    await clickButton(contents, 'Save sandbox settings', undefined, {until: () => document.body.innerText.includes('Sandbox settings saved.')});
  } finally {
    dialog.showMessageBox = original;
  }
  assert.equal(reviews.length, 2);
  assert.equal((await snapshot()).settings.vmDisk, disk);
  await clickButton(contents, 'Check again', undefined, {until: () => document.body.innerText.includes('Sandbox status checked.')});
  const after = await snapshot();
  assert.equal(after.settings.vmDisk, disk);
  assert.equal(after.statuses.find(row => row.kind === 'vm')?.availability, 'unavailable');
  assert.deepEqual(after.runs, [], 'settings and rechecks start no workers');
  await screenshot(contents, 'sandbox-providers');
}

export async function run({window, electron: {dialog}}) {
  return exerciseSandboxProviders(window, dialog);
}
