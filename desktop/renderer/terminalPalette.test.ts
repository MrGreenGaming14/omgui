import assert from 'node:assert/strict';
import test from 'node:test';
import {createElement, Fragment} from 'react';
import {renderToStaticMarkup} from 'react-dom/server';
import {paintTerminalRange} from './terminalOutputText';
import {parseTerminalOutput, terminalEmphasis, terminalRuns} from './terminalPalette';

test('theme ANSI foreground and background survive independent resets', () => {
  const runs = terminalRuns('plain \x1b[91;44mcolored\x1b[39m background\x1b[49m plain');
  assert.notEqual(typeof runs, 'string');
  if (typeof runs === 'string') return;
  const slot = (color?: string) => color?.match(/^var\(--omgui-term-(\d+),\s*#[\da-f]{6}\)$/i)?.[1];
  assert.deepEqual(runs.map(({text, fg, bg}) => [text, slot(fg), slot(bg)]), [
    ['plain ', undefined, undefined], ['colored', '9', '4'],
    [' background', undefined, '4'], [' plain', undefined, undefined],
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

test('mixed failed output retains the supplied emphasis without coloring the failure text', () => {
  const {text, spans} = parseTerminalOutput(
    '\x1b[1;32mstdout\x1b[22m green\x1b[39m plain\r\n'
    + '\x1b[3;4;9;91mstderr\x1b[23;24;29m red\x1b[m\n[exit code 7]');
  assert.equal(text, 'stdout green plain\nstderr red\n[exit code 7]');
  assert.deepEqual(spans?.map(({start, end, fg, emphasis}) => [
    text.slice(start, end), fg?.match(/--omgui-term-\d+/)?.[0], emphasis,
  ]), [
    ['stdout', '--omgui-term-2', terminalEmphasis.bold],
    [' green', '--omgui-term-2', 0],
    ['stderr', '--omgui-term-9', terminalEmphasis.italic | terminalEmphasis.underline | terminalEmphasis.strike],
    [' red', '--omgui-term-9', 0],
  ]);
  assert.deepEqual(parseTerminalOutput(text), {text});
});

test('cursor, hyperlink, control-string and incomplete escapes never become output text or links', () => {
  const output = parseTerminalOutput(
    '\x1b[31mone\x1b[2K\x1b]8;;https://example.invalid/\x1b\\two\x1b]8;;\x07'
    + '\x90hidden device payload\x9c\x1b[?25l\x1b(0\x00\x08 three\x1b[38;2;');
  assert.equal(output.text, 'onetwo three');
  assert.equal(output.spans?.length, 1);
  assert.equal(output.spans?.[0].end, output.text.length);
  assert.equal(terminalRuns('still plain\x1b]52;c;ignored'), 'still plain');
});

test('clipped output paints only the visible slice, including styles active before its first line', () => {
  const output = parseTerminalOutput('\x1b[31;3;4mearlier line\n<tag>\x1b[0m plain remainder');
  const start = output.text.indexOf('\n') + 1;
  const markup = renderToStaticMarkup(createElement(Fragment, null, paintTerminalRange(output, start, start + 11)));
  assert.match(markup, /color:var\(--omgui-term-1,/);
  assert.match(markup, /-webkit-text-fill-color:currentColor/);
  assert.match(markup, /font-style:italic[;"]/);
  assert.match(markup, /text-decoration-line:underline[;"]/);
  assert.match(markup, />&lt;tag&gt;<\/span> plain$/);
  assert.doesNotMatch(markup, /earlier|remainder|<tag>/);
});
