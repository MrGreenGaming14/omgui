import assert from 'node:assert/strict';
import {once} from 'node:events';
import {writeFile} from 'node:fs/promises';
import {join, resolve} from 'node:path';
import {ready, evaluate, expectPage, pressKey, screenshot, selectSession, typeMessage, traceScrollReversal} from '../../../../tooling/driver/ui.mjs';
import {assertStopped} from '../../../../tooling/driver/fixtures/journal.mjs';
import {orchard, station, streamingTurn} from '../../../../tooling/driver/fixtures/codex.mjs';

export const turns = 7;
let transcriptReads = 0;

export function before({ipcMain}) {
  const handle = ipcMain.handle.bind(ipcMain);
  ipcMain.handle = (channel, listener) => {
    if (channel === 'omgui:transcript') {
    return handle(channel, (...args) => { transcriptReads++; return listener(...args); });
    }
    return handle(channel, listener);
  };
}

async function exerciseStreaming(window, reads) {
  const contents = window.webContents;
  await once(contents, 'did-finish-load');
  window.focus();
  contents.focus();
  window.setContentSize(1280, 800);
  await selectSession(contents, orchard, station);
  const atBottom = ({transcript}, after = 0) => {
    const chat = transcript.closest('.chat-layout');
    return chat.scrollTop > after && chat.scrollHeight - chat.clientHeight - chat.scrollTop < 1 && chat.scrollTop;
  };
  await expectPage(contents, 'a scrollable transcript following the latest message', atBottom);
  await typeMessage(contents, streamingTurn.prompt);
  const finishTrace = await traceScrollReversal(contents);
  pressKey(contents, 'Enter');
  const advance = step => writeFile(join(process.env.OMGUI_SMOKE_ROOT, `stream-${step}`), '');
  const expectReply = (text, working) => expectPage(contents, `exact ${working ? 'partial' : 'final'} reply: ${text}`,
    ({button, ready, transcript, visible}, text, working) => {
      const rows = [...transcript.querySelectorAll('[data-transcript-message]')].filter(visible);
      return rows.at(-1)?.innerText.trim() === text && (working ? ready(button('Interrupt')) : !button('Interrupt'));
    }, text, working);
  await expectReply(streamingTurn.prompt, true);
  await expectPage(contents, 'the sent message at the bottom', atBottom);
  assert.ok(reads() > 0, 'The real transcript IPC must establish the initial view');
  const timings = [];
  let prefix = '';
  let baseline;
  for (const [index, chunk] of streamingTurn.chunks.entries()) {
    const started = performance.now();
    await advance(index);
    prefix += chunk;
    await expectReply(prefix, true);
    timings.push(Math.round(performance.now() - started));
    if (index === 0) baseline = reads();
    else assert.equal(reads(), baseline, 'Appending model text must not reload the transcript');
    if (index === 1) await screenshot(contents, 'streaming');
  }
  await advance('finish');
  await expectReply(prefix, false);
  const latest = await expectPage(contents, 'the streamed reply at the bottom', atBottom);
  const reversal = await finishTrace();
  assert.ok(reversal <= 1, `Sending scrolled back ${reversal}px before following the reply`);

  await typeMessage(contents, 'A long draft\n'.repeat(12));
  await expectPage(contents, 'composer growth keeps the last message above the draft', atBottom, latest);
  pressKey(contents, 'A', ['control']);
  await expectPage(contents, 'the long draft selected before replacing it', ({composer}) =>
    composer.selectionStart === 0 && composer.selectionEnd === composer.value.length);
  await typeMessage(contents, orchard.prompt);
  await evaluate(contents, () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  await expectPage(contents, 'the latest message before scrolling up', atBottom);
  const point = await evaluate(contents, ({transcript}) => {
    const {x, y, width, height} = transcript.closest('.chat-layout').getBoundingClientRect();
    return {x: Math.round(x + width / 2), y: Math.round(y + height / 3)};
  });
  contents.sendInputEvent({type: 'mouseWheel', ...point, deltaX: 0, deltaY: Math.ceil(latest * 2)});
  await expectPage(contents, 'scrolling back to the first message',
    ({transcript}) => transcript.closest('.chat-layout').scrollTop === 0);
  pressKey(contents, 'Enter');
  await expectReply(orchard.reply, false);
  assert.equal(await evaluate(contents, ({transcript}) => transcript.closest('.chat-layout').scrollTop),
    0, 'Sending while reading history keeps the reading position');
  console.log(`Streaming passed: gate-to-visible ${timings.join(', ')} ms; no append-only refetches; final reply exact; ` +
    `send reversal ${reversal}px; reading position preserved.`);
}

export async function verify({fixture, journal, open, root}) {
  await fixture();
  await journal();
  await open();
  await assertStopped(root);
}

export async function run({window}) {
  return exerciseStreaming(window, () => transcriptReads);
}
