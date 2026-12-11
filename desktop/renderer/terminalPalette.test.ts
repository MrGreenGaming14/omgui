import assert from 'node:assert/strict';
import test from 'node:test';
import {terminalRuns} from './terminalPalette';

test('theme ANSI foreground and background survive independent resets', () => {
  const runs = terminalRuns('plain \x1b[91;44mcolored\x1b[39m background\x1b[49m plain');
  assert.notEqual(typeof runs, 'string');
  if (typeof runs === 'string') return;
  assert.deepEqual(runs.map(({text, fg, bg}) => [text, fg?.match(/^var\(--omgui-term-\d+/)?.[0], bg?.match(/^var\(--omgui-term-\d+/)?.[0]]), [
    ['plain ', undefined, undefined], ['colored', 'var(--omgui-term-9', 'var(--omgui-term-4'],
    [' background', undefined, 'var(--omgui-term-4'], [' plain', undefined, undefined],
  ]);
});

test('extended colors do not accidentally reset coexisting terminal paint', () => {
  const runs = terminalRuns('\x1b[34;48;2;0;1;2mcolor\x1b[38;5;10m index\x1b[0m end');
  assert.notEqual(typeof runs, 'string');
  if (typeof runs === 'string') return;
  assert.match(runs[0].fg ?? '', /^var\(--omgui-term-4,/);
  assert.match(runs[1].fg ?? '', /^var\(--omgui-term-10,/);
  assert.deepEqual(runs.map(run => run.bg), ['rgb(0 1 2)', 'rgb(0 1 2)', undefined]);
});
