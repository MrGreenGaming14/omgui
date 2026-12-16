import {appData} from '../../../../tooling/driver/isolation.mjs';
import {waitFor, ready, click, clickButton, selectSession, typeMessage, tileUI} from '../../../../tooling/driver/ui.mjs';
import {assertStopped} from '../../../../tooling/driver/fixtures/journal.mjs';
import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {exerciseAurora, exerciseTheme} from './theme.mjs';

export async function verify({fixture, journal, open, env, root}) {
  env.OMGUI_SMOKE_THEMES = '1';
  await fixture();
  await journal();
  await open();
  await assertStopped(root);
}

export async function run({window, electron: {BrowserWindow}}) {
  const contents = await ready(window);
  await selectSession(contents, orchard, station);
  await exerciseAurora(window, tileUI);
  await clickButton(contents, 'Arrange layout', {pane: 'chat'});
  await clickButton(contents, 'Split vertically', 'menu');
  await clickButton(contents, 'Composer', 'menu');
  const draft = 'Keep this unsent draft while editing the theme';
  await click(contents, 'Message in the split Composer pane',
    ({composer, paneFor}) => paneFor('composer')?.contains(composer) && composer,
    {until: ({composer}) => document.activeElement === composer});
  await typeMessage(contents, draft);
  await clickButton(contents, 'Open in a window', {pane: 'composer'});
  const detached = await waitFor(() => BrowserWindow.getAllWindows().find(other => other !== window), () => 'Missing detached composer');
  await exerciseTheme(window, detached, appData(), draft, tileUI);
}
