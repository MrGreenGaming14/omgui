import assert from 'node:assert/strict';
import {test} from 'node:test';
import {commandSuggestions, completionInsertion, draftModelSelection, modelArgumentSuggestions, slashCompletion} from './composerCompletion';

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

const choices = {
  models: [
    {id: 'example/reasoner', name: 'A Good Model', efforts: ['low', 'medium', 'high']},
    {id: 'other/plain', name: 'Plain Model', efforts: []},
  ],
  roles: ['smol', 'plan'],
  efforts: ['off', 'low', 'high'],
};

test('an empty model argument browses models without falling back to the command token', () => {
  for (const text of ['/model ', '/model  ', '  /model\t']) {
    const token = slashCompletion(text, text.length, text.length)!;
    assert.deepEqual(token, {start: text.length, end: text.length, query: '', argument: 'model'});
    assert.deepEqual(modelArgumentSuggestions(token, choices).map(row => row.label), ['example/reasoner', 'other/plain']);
    assert.equal(text + completionInsertion(text, token, 'example/reasoner'), `${text}example/reasoner `);
  }
  assert.equal(slashCompletion('/model ', 7, 7, []), null, 'a live session may not advertise a command');
});

test('model, role and effort arguments stay limited to the matching catalog', () => {
  const labels = (text: string) => modelArgumentSuggestions(slashCompletion(text, text.length, text.length)!, choices).map(row => row.label);
  assert.deepEqual(labels('/switch example/re'), ['example/reasoner']);
  assert.deepEqual(labels('/model good'), ['example/reasoner']);
  assert.deepEqual(labels('/role sm'), ['smol']);
  assert.deepEqual(labels('/effort hi'), ['high']);
  assert.deepEqual(labels('/effort me'), [], 'medium is absent for the active model');
  assert.deepEqual(labels('/models example/reasoner:me'), ['example/reasoner:medium']);
  assert.deepEqual(labels('/model other/plain:h'), []);
});

test('model completion replaces a whole argument at the caret without disturbing following text', () => {
  const text = ' /switch example/old trailing';
  const caret = ' /switch example/'.length;
  const token = slashCompletion(text, caret, caret)!;
  assert.equal(text.slice(0, token.start) + completionInsertion(text, token, 'example/reasoner') + text.slice(token.end),
    ' /switch example/reasoner trailing');
  assert.equal(slashCompletion(text, caret, caret + 1), null);
  assert.equal(slashCompletion(text, text.length, text.length), null);
});

test('draft model commands apply a real choice or leave the input for correction', () => {
  assert.deepEqual(draftModelSelection('/model example/reasoner:medium ', choices),
    {kind: 'model', value: 'example/reasoner', modelEffort: 'medium'});
  assert.deepEqual(draftModelSelection('/switch @smol', choices), {kind: 'role', value: 'smol'});
  assert.equal(draftModelSelection('/model other/plain:medium', choices), null);
  assert.equal(draftModelSelection('/effort medium', choices), null);
  assert.equal(draftModelSelection('/role plan\nordinary prompt', choices), null);
});
