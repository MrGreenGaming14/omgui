import assert from 'node:assert/strict';
import {test} from 'node:test';
import {parseMarkdown, parseMarkdownAst} from '@astryxdesign/core/Markdown/parser';
import {groupPreviews, isSettledPreview, mayGroupPreviews, type PreviewItem} from './previewGalleryModel';

function groups(markdown: string) {
  return groupPreviews(parseMarkdownAst(markdown, {math: true}).children, items => ({items}))
    ?.map(node => 'items' in node ? node.items : node.type);
}

function image(url: string, label: string): PreviewItem {
  return {url, label, image: true};
}

test('adjacent standalone images in separate paragraphs share one gallery', () => {
  assert.deepEqual(groups('Here they are:\n\n![Wide](wide.png)\n\n![Narrow](narrow.png)\n\nDone.'), [
    'paragraph', [image('wide.png', 'Wide'), image('narrow.png', 'Narrow')], 'paragraph',
  ]);
  assert.deepEqual(groups('![Wide](wide.png)\n![Narrow](narrow.png)'), [
    [image('wide.png', 'Wide'), image('narrow.png', 'Narrow')],
  ]);
});

test('a run joins inline preview paragraphs, standalone images and file links', () => {
  assert.deepEqual(groups('![A](a.png) · ![B](b.png)\n\n![C](c.png)\n\n[Report](report.pdf)'), [[
    image('a.png', 'A'), image('b.png', 'B'), image('c.png', 'C'), {url: 'report.pdf', label: 'Report', image: false},
  ]]);
});

test('adjacent reference-style previews share one gallery', () => {
  const markdown = 'Shots:\n\n![Wide][wide]\n\n![Narrow][]\n\n[Report][report]\n\nDone.\n\n'
    + '[wide]: wide.png\n[narrow]: <narrow.png>\n[report]: report.pdf "Quarterly"\n';
  assert.ok(mayGroupPreviews(markdown));
  assert.deepEqual(groups(markdown), [
    'paragraph',
    [image('wide.png', 'Wide'), image('narrow.png', 'Narrow'), {url: 'report.pdf', label: 'Report', image: false}],
    'paragraph',
  ]);
  assert.equal(groups('![Wide][wide]\n\n![Remote][remote]\n\n[wide]: wide.png\n[remote]: https://example.com/r.png\n'),
    undefined);
});

test('ordinary text skips the grouping pass', () => {
  assert.equal(mayGroupPreviews('Plain prose with one [link](a.md).'), false);
  assert.ok(mayGroupPreviews('![A](a.png) ![B](b.png)'));
});

test('a lone preview keeps its own block', () => {
  assert.equal(groups('![Only](only.png)'), undefined);
  assert.equal(groups('Intro\n\n![Only](only.png)\n\nOutro'), undefined);
});

test('prose, headings and other blocks end a run', () => {
  assert.equal(groups('![A](a.png)\n\nBetween them.\n\n![B](b.png)'), undefined);
  assert.equal(groups('![A](a.png)\n\n#### Next\n\n![B](b.png)'), undefined);
  assert.equal(groups('![A](a.png)\n\n---\n\n![B](b.png)'), undefined);
  assert.equal(groups('See ![A](a.png) and ![B](b.png)'), undefined);
  assert.equal(groups('- ![A](a.png)\n- ![B](b.png)'), undefined);
  assert.equal(groups('> ![A](a.png)\n>\n> ![B](b.png)'), undefined);
});

test('remote, unsafe and ordinary links are never previews', () => {
  assert.equal(groups('![A](https://example.com/a.png)\n\n![B](https://example.com/b.png)'), undefined);
  assert.equal(groups('![A](https://user:secret@example.com/a.png)\n\n![B](b.png)'), undefined);
  assert.equal(groups('![A](../a.png)\n\n![B](b.png)'), undefined);
  assert.equal(groups('![A](a.png?raw)\n\n![B](b.png)'), undefined);
  assert.equal(groups('[Site](https://example.com)\n\n![B](b.png)'), undefined);
  assert.equal(groups('![A](a.png)\n\n![Remote](https://example.com/r.png)\n\n![B](b.png)'), undefined);
});

test('drive paths group regardless of client platform', () => {
  const markdown = '![A](C:/shots/a.png)\n\n![B](C:/shots/b.png)';
  assert.deepEqual(parseMarkdown(markdown, {math: true}).map(isSettledPreview), [true, true]);
  assert.deepEqual(groups(markdown), [[image('C:/shots/a.png', 'A'), image('C:/shots/b.png', 'B')]]);
});

test('settled streaming blocks use the same preview test', () => {
  const blocks = parseMarkdown('![A](a.png)\n\n![A](a.png) ![B](b.png)\n\n[Report](report.pdf)\n\nProse.\n\n'
    + '![Remote](https://example.com/r.png)\n\n#### Heading', {math: true});
  assert.deepEqual(blocks.map(isSettledPreview), [true, true, true, false, false, false]);
});
