import assert from 'node:assert/strict';
import {test} from 'node:test';
import {commandSuggestions, completionInsertion, slashCompletion} from './composerCompletion';

test('command browse and alias filtering retain rows beyond the historic cap', () => {
  const commands = Array.from({length: 73}, (_, index) => ({name: `task${index + 1}`, aliases: [`run${index + 1}`]}));
  assert.equal(commandSuggestions(commands, '', true).at(-1)?.label, '/task73');
  assert.deepEqual(commandSuggestions(commands, 'run73', true).map(row => row.label), ['/task73']);
  assert.deepEqual(commandSuggestions([{name: 'resume'}, {name: 'branch'}, {name: 'branching'}, {name: 'two words'}], '', true)
    .map(row => row.label), ['/branching']);
  assert.deepEqual(commandSuggestions([{name: 'resume-project'}], 'resume', true), []);
});

test('an ACP session offers every advertised command, including the omp session controls', () => {
  const commands = [
    {name: 'modern-web-guidance', description: 'Modern web guidance'},
    {name: 'chrome-extensions', description: 'Chrome extensions'},
    {name: 'resume'},
  ];
  assert.deepEqual(commandSuggestions(commands, 'modern', false).map(row => row.label), ['/modern-web-guidance']);
  assert.deepEqual(commandSuggestions(commands, '', false).map(row => row.label),
    ['/modern-web-guidance', '/chrome-extensions', '/resume']);
  assert.deepEqual(commandSuggestions(commands, 'resume', false).map(row => row.label), ['/resume']);
});

test('completion replaces only the leading command token, not its arguments or a path', () => {
  const text = '  /annote orchard';
  const token = slashCompletion(text, 6, 6);
  assert.deepEqual(token, {start: 2, end: 9, query: 'ann'});
  assert.equal(text.slice(0, token!.start) + completionInsertion(text, token!, '/annotate') + text.slice(token!.end), '  /annotate orchard');
  const pathLike = slashCompletion('/skill:docs/write', 17, 17);
  assert.equal(pathLike?.query, 'skill:docs/write');
  assert.deepEqual(commandSuggestions([{name: 'skill:docs/write'}], pathLike!.query, true).map(row => row.label), ['/skill:docs/write']);
  assert.equal(slashCompletion('look at /ann', 12, 12), null);
  assert.equal(slashCompletion('/a', 1, 2), null);
});
