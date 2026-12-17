import {resolve} from 'node:path';
import {readyWorkbench, click, clickButton, clickTab, evaluate, expectPage, press, screenshot, resizeBetween, chooseFromPicker} from '../../../../tooling/driver/ui.mjs';

async function exerciseLayoutTemplates(window) {
  const contents = await readyWorkbench(window);
  const arrange = async (pane, action) => {
    await clickButton(contents, 'Arrange layout', {pane});
    await clickButton(contents, action, 'menu');
  };
  const development = ({paneIds, paneRect}) => {
    if (document.querySelector('dialog[aria-label="Layout templates"]')) return false;
    const files = paneRect('files'), chat = paneRect('chat'), terminal = paneRect('terminal');
    return paneIds().length === 3 && files && chat && terminal && files.right <= chat.left &&
      terminal.left === chat.left && chat.bottom <= terminal.top && Math.abs(files.width / innerWidth - .25) < .01 &&
      Math.abs(chat.height / files.height - 2 / 3) < .01 && files.width;
  };

  const template = ({point}, name) => {
    const cards = document.querySelectorAll('dialog[open][aria-label="Layout templates"] .astryx-clickable-card');
    return point([...cards].find(card => card.innerText.includes(name)));
  };
  const applyTemplate = (name, until) => click(contents, `the ${name} preview`, template, {args: [name], until});
  await arrange('chat', 'Layout templates');
  await expectPage(contents, 'three labeled layout previews', ({visible}) => {
    const previews = document.querySelectorAll('dialog[open][aria-label="Layout templates"] [role="img"][aria-label]');
    return previews.length === 3 && [...previews].every(visible);
  });
  if (process.env.OMGUI_SCREENSHOT) {
    await evaluate(contents, async () => {
      const dialog = document.querySelector('dialog[open][aria-label="Layout templates"]');
      await Promise.all(dialog.getAnimations({subtree: true}).map(animation => animation.finished));
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    });
    await screenshot(contents, 'templates');
  }
  const width = await applyTemplate('Development', development);
  if (process.env.OMGUI_SCREENSHOT) {
    await contents.executeJavaScript('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
    await screenshot(contents, 'development');
  }
  await resizeBetween(contents, 'files', 'chat', {x: 80, y: 0});
  await expectPage(contents, 'a resized Files pane', ({paneRect}, width) => paneRect('files').width > width + 50, width);
  await arrange('terminal', 'Replace tile');
  await clickButton(contents, 'Notes', 'menu');
  await arrange('notes', 'Move tile here');
  await clickButton(contents, 'Chat', 'menu');
  const customized = ({paneIds, paneFor, paneRect}, width) =>
    paneIds().length === 2 && paneRect('files')?.width > width + 50 && paneFor('chat') === paneFor('notes') &&
    paneFor('chat') && !paneFor('terminal');
  await expectPage(contents, 'the edited two-pane layout', customized, width);
  await arrange('chat', 'Layout templates');
  await applyTemplate('Development', development);

  await clickTab(contents, 'chat');
  await expectPage(contents, 'keyboard focus on Chat after applying the template', ({tabFor}) =>
    document.activeElement === tabFor('chat'));
  await press(contents, 'K', {
    in: ({tabFor}) => tabFor('chat'), modifiers: ['control'],
    until: ({commandPalette}) => commandPalette?.querySelector('input') === document.activeElement,
  });
  await chooseFromPicker(contents, 'commandPalette', 'layout templates', 'Layout templates');
  await applyTemplate('Code review', ({paneIds, paneRect}) => {
    const chat = paneRect('chat'), diff = paneRect('diff');
    return paneIds().length === 2 && chat && diff && chat.right <= diff.left && Math.abs(chat.width / innerWidth - 1 / 3) < .01;
  });
  await arrange('chat', 'Layout templates');
  await applyTemplate('Blank', ({button, ready}) => ready(button('Choose a tile')));
  await clickButton(contents, 'Choose a tile');
  await chooseFromPicker(contents, 'tileCatalog', 'profiles', 'Profiles');
  await expectPage(contents, 'Profiles replacing the blank pane', ({paneIds, paneFor, button}) =>
    paneIds().length === 1 && !paneFor('blank') && button('Layout templates', paneFor('profiles')) !== undefined);
  await clickButton(contents, 'Layout templates', {pane: 'profiles'});
  await expectPage(contents, 'the Development preview', template, 'Development');
  await press(contents, 'Escape', {
    in: () => document.querySelector('dialog[open][aria-label="Layout templates"] :focus, dialog[open][aria-label="Layout templates"]:focus'),
    until: () => !document.querySelector('dialog[open][aria-label="Layout templates"]'),
  });
  await click(contents, 'Switch back to the original Development profile', ({button, point}) => {
    let row = [...document.querySelectorAll('section[aria-label="Profiles"] *')].find(node => node.textContent === 'development');
    while (row && !button('Switch', row)) row = row.parentElement;
    return row && point(button('Switch', row));
  }, {until: customized, untilArgs: [width]});
  console.log('Layout templates passed: previews, geometry, edits, reuse, blank start and return to a saved profile');
}

export async function run({window}) {
  return exerciseLayoutTemplates(window);
}
