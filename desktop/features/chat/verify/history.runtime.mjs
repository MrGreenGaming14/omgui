import {ready, tileUI, traceScrollReversal} from '../../../../tooling/driver/ui.mjs';
import {exerciseChat, seedChat} from './chat.mjs';

export function before({nativeTheme}) {
  nativeTheme.themeSource = process.argv.includes('--dark') ? 'dark' : 'light';
}

export const seed = seedChat;

export async function verify({fixture, journal, open}) {
  await fixture();
  await journal(25_000);
  await open({switches: ['--disable-smooth-scrolling', '--disable-features=OverlayScrollbar'], timeout: 40_000});
}

export async function run({window}) {
  await ready(window);
  return exerciseChat(window, {...tileUI, traceScrollReversal});
}
