import assert from 'node:assert/strict';
import {mkdir, readFile, writeFile, rm, symlink} from 'node:fs/promises';
import {join} from 'node:path';
import {appData} from '../../../../tooling/driver/isolation.mjs';
import {readyWorkbench, clickButton, expectPage, mouseClick, screenshot} from '../../../../tooling/driver/ui.mjs';

async function exerciseHostLimits(window, dialog) {
  const contents = await readyWorkbench(window);
  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'Tools', 'menu');
  mouseClick(contents, await expectPage(contents, 'Remote hosts', ({point}) =>
    point(document.querySelector('[role="radio"][data-value="hosts"]'))));
  await clickButton(contents, 'Limits');
  mouseClick(contents, await expectPage(contents, 'an allowed path input', ({point}) =>
    point(document.querySelector('input[aria-label="Allowed path"]'))));
  await expectPage(contents, 'keyboard focus on the allowed path', () =>
    document.activeElement?.matches('input[aria-label="Allowed path"]'));
  await contents.insertText('/srv/app');
  await clickButton(contents, 'Add path');
  await expectPage(contents, 'the pending path', ({button}) => Boolean(button('Remove /srv/app')));

  const config = join(appData(), 'config.toml');
  const before = await readFile(config, 'utf8');
  const original = dialog.showMessageBox;
  let approve = false;
  dialog.showMessageBox = async (_parent, options) => {
    assert.equal(options.title, 'Save host limits?');
    assert.match(options.detail, /Allowed paths: \/srv\/app$/);
    return {response: options.buttons.indexOf(approve ? 'Save limits' : 'Cancel'), checkboxChecked: false};
  };
  try {
    await clickButton(contents, 'Save limits');
    await expectPage(contents, 'cancellation retains the draft', ({button}) =>
      document.body.innerText.includes('Limits were not changed.') && Boolean(button('Remove /srv/app')));
    assert.equal(await readFile(config, 'utf8'), before);
    approve = true;
    await clickButton(contents, 'Save limits');
    await expectPage(contents, 'a successful save without a warning', ({button}) =>
      !button('Save limits') && document.body.innerText.includes('asks first · /srv/app') &&
      [...document.querySelectorAll('[role="status"]')].some(node => node.innerText === 'Saved build.'));
    assert.match(await readFile(config, 'utf8'), /\/srv\/app/);
    await screenshot(contents, 'host-limits');
  } finally {
    dialog.showMessageBox = original;
  }

  await rm(join(process.env.OMGUI_SMOKE_ROOT, 'bin', 'ssh'));
  await clickButton(contents, 'Limits');
  await clickButton(contents, 'Remove /srv/app');
  await clickButton(contents, 'Save limits');
  await expectPage(contents, 'the committed edit and SSH warning', ({button}) =>
    !button('Save limits') && document.body.innerText.includes('Saved build. Some Remote hosts') &&
    document.body.innerText.includes('asks first · no paths'));
  assert.doesNotMatch(await readFile(config, 'utf8'), /\/srv\/app/);

  await clickButton(contents, 'Limits');
  const invalid = 'version = [';
  await writeFile(config, invalid);
  await clickButton(contents, 'Save limits');
  await expectPage(contents, 'a failed save with the editor still open', ({button}) =>
    Boolean(button('Save limits') && document.querySelector('.tools-form + [role="alert"], .tools-card [role="alert"]')));
  assert.equal(await readFile(config, 'utf8'), invalid);
}

export async function verify({open, env}) {
  await mkdir(appData(env));
  await writeFile(join(appData(env), 'config.toml'), 'version = 1\n[remote_hosts.build]\nhost = "build.invalid"\n');
  await symlink('/usr/bin/ssh', join(env.PATH, 'ssh'));
  await open();
}

export async function run({window, electron: {dialog}}) {
  return exerciseHostLimits(window, dialog);
}
