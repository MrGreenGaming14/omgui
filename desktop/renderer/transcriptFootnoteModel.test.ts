import assert from 'node:assert/strict';
import {test} from 'node:test';
import {parseMarkdownAst, type MarkdownAstNode, type MarkdownAstNodeMap} from '@astryxdesign/core/Markdown/parser';
import {createTranscriptFootnotes, type FootnoteNode} from './transcriptFootnoteModel';

const footnotes = createTranscriptFootnotes({
  reference: {render: ({node}) => node.data.number ?? node.source, toText: node => node.source ?? String(node.data.number)},
  note: {render: ({node}) => node.source ?? node.data.content, toText: node => node.source ?? node.data.content},
});

function nodes<Extension extends never | FootnoteNode, Type extends keyof MarkdownAstNodeMap<Extension>>(
  node: MarkdownAstNode<Extension>, type: Type,
): MarkdownAstNodeMap<Extension>[Type][] {
  const matches: MarkdownAstNodeMap<Extension>[Type][] = [];
  const visit = (current: MarkdownAstNode<Extension>) => {
    if (current.type === type) matches.push(current as MarkdownAstNodeMap<Extension>[Type]);
    if ('children' in current) current.children.forEach(visit);
  };
  visit(node);
  return matches;
}

const parse = (source: string) => parseMarkdownAst(source, {plugins: [footnotes]});

test('forward footnotes are numbered by first use, shared by repeated references, and moved after reply prose', () => {
  const root = parse('Lead [^second], [^first], then [^SECOND].\n[^first]: Alpha.\n[^second]: Beta.\n\nStill part of the reply.');
  const extensions = nodes(root, 'extension');
  assert.deepEqual(extensions.map(node => [node.name, node.data.number]), [
    ['reference', 1], ['reference', 2], ['reference', 1], ['note', 1], ['note', 2],
  ]);
  assert.deepEqual(root.children.map(node => node.type), ['paragraph', 'paragraph', 'extension', 'extension']);
  assert.equal(nodes(root.children[1], 'text')[0].value, 'Still part of the reply.');
  assert.deepEqual(extensions.flatMap(node => node.name === 'note' ? [node.data.content] : []), ['Beta.', 'Alpha.']);
});

test('case and canonical Unicode variants resolve only within the reply being parsed', () => {
  const source = 'First [^CAFÉ] then [^cafe\u0301].';
  const resolved = parse(`${source}\n\n[^Café]: In this reply.`);
  assert.deepEqual(nodes(resolved, 'extension').map(node => node.data.number), [1, 1, 1]);

  const unresolved = parse(source);
  assert.deepEqual(nodes(unresolved, 'extension').map(node => [node.data.number, node.source]), [
    [undefined, '[^CAFÉ]'], [undefined, '[^cafe\u0301]'],
  ]);

  const other = parse('Next reply [^CAFÉ].\n\n[^cafe\u0301]: Different note.');
  assert.deepEqual(nodes(other, 'extension').map(node => node.data), [
    {label: 'CAFÉ', number: 1}, {label: 'cafe\u0301', number: 1, content: 'Different note.'},
  ]);
});

test('a continued definition preserves Markdown and exact fenced code after a blank line', () => {
  const root = parse([
    'Reply [^sample].',
    '',
    '[^sample]:',
    '\t**Bold note.**',
    '    More detail.',
    '',
    '    ```ts',
    '    const count = 2;',
    '',
    '      print(count);',
    '    ```',
    '',
    'This unindented paragraph stays in the reply.',
  ].join('\n'));
  const note = root.children.at(-1);
  assert.ok(note?.type === 'extension' && note.name === 'note' && note.data.number === 1);
  const body = parseMarkdownAst(note.data.content);
  assert.equal(nodes(nodes(body, 'strong')[0], 'text')[0].value, 'Bold note.');
  const code = nodes(body, 'code')[0];
  assert.equal(code.lang, 'ts');
  assert.equal(code.value, 'const count = 2;\n\n  print(count);');
  assert.equal(nodes(root.children[1], 'text')[0].value, 'This unindented paragraph stays in the reply.');
});

test('escaped markers, code, link labels and image alt never become footnote controls', () => {
  const root = parse([
    'Escaped \\[^real], inline `[^real]`, [read [^real]](/guide), and ![alt [^real]](shot.png).',
    '',
    '```md',
    '[^real]: Fake fenced definition.',
    '[^only-code]: Not a definition.',
    '```',
    '',
    'An inline span `starts here',
    '[^real]: Fake definition in a multiline code span.',
    'and ends here`.',
    '',
    'Real use [^real] and unresolved [^only-code].',
    '',
    '[^real]: Real note.',
  ].join('\n'));
  const extensions = nodes(root, 'extension');
  assert.deepEqual(extensions.map(node => [node.name, node.data.label, node.data.number]), [
    ['reference', 'real', 1], ['reference', 'only-code', undefined], ['note', 'real', 1],
  ]);
  assert.equal(nodes(root, 'link')[0].url, '/guide');
  assert.equal(nodes(root, 'image')[0].alt, 'alt [^real]');
  assert.ok(nodes(root, 'inlineCode').some(node => node.value.includes('[^real]: Fake definition')));
  assert.match(nodes(root, 'code')[0].value, /\[\^only-code\]:/);
  assert.match(nodes(root.children[0], 'text').map(node => node.value).join(''), /Escaped \[\^real\]/);
});

test('unused and duplicate definitions stay literal in place without consuming ordinary prose', () => {
  const root = parse([
    'Reference [^used].',
    '',
    '[^used]: First definition.',
    '[^USED]: Duplicate definition.',
    '    Duplicate continuation.',
    '[^unused]: Unused definition.',
    'Ordinary prose with [^missing]: a colon mid-line is not a definition.',
  ].join('\n'));
  const notes = nodes(root, 'extension').filter(node => node.name === 'note');
  assert.deepEqual(notes.map(node => [node.data.number, node.source ?? node.data.content]), [
    [undefined, '[^USED]: Duplicate definition.\n    Duplicate continuation.'],
    [undefined, '[^unused]: Unused definition.'],
    [1, 'First definition.'],
  ]);
  assert.match(nodes(root.children.at(-2)!, 'text').map(node => node.value).join(''), /a colon mid-line is not a definition/);
  assert.equal(nodes(root, 'extension').find(node => node.data.label === 'missing')?.source, '[^missing]');
});

test('ordinary reply-wide reference links are available when the note Markdown is rendered separately', () => {
  const root = parse([
    'Reply [^links] and [guide].',
    '',
    '[^links]: See **[the guide][guide]** and ![screenshot][photo].',
    '',
    '[guide]: /docs/guide',
    '[photo]: image.png',
  ].join('\n'));
  const note = root.children.at(-1);
  assert.ok(note?.type === 'extension' && note.name === 'note');
  const body = parseMarkdownAst(note.data.content);
  assert.equal(nodes(nodes(body, 'strong')[0], 'link')[0].url, '/docs/guide');
  assert.equal(nodes(body, 'image')[0].url, 'image.png');
  assert.equal(nodes(root, 'link')[0].url, '/docs/guide');
});

test('empty, escaped and over-indented definition-shaped lines do not resolve references', () => {
  const root = parse([
    'Examples: [^empty], [^escaped] and [^indented].',
    '',
    '[^empty]:',
    '',
    '\\[^escaped]: Not a note.',
    '',
    '    [^indented]: Not a top-level note.',
  ].join('\n'));
  assert.deepEqual(nodes(root, 'extension').map(node => [node.name, node.data.number, node.source]), [
    ['reference', undefined, '[^empty]'],
    ['reference', undefined, '[^escaped]'],
    ['reference', undefined, '[^indented]'],
  ]);
  assert.match(nodes(root, 'text').map(node => node.value).join(''), /\[\^escaped\]: Not a note\./);
  assert.match(nodes(root, 'text').map(node => node.value).join(''), /\[\^indented\]: Not a top-level note\./);
});

test('an ordinary link definition does not let a note claim detached indented prose', () => {
  const root = parse([
    '[Guide] and a footnote [^sample].',
    '',
    '[^sample]: A note.',
    '',
    '[guide]: /docs',
    '    Detached prose.',
  ].join('\n'));
  assert.equal(nodes(root, 'link')[0].url, '/docs');
  // A discontinuous definition stays literal rather than becoming a numbered footnote.
  const extensions = nodes(root, 'extension');
  assert.deepEqual(extensions.map(node => [node.name, node.data.number]), [['reference', undefined], ['note', undefined]]);
  assert.equal(extensions[0].source, '[^sample]');
  assert.match(extensions[1].source ?? '', /^\[\^sample\]: A note\.[\s\S]*Detached prose\./);
});
