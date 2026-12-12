import {parseMarkdownAst, type MarkdownAstNode, type MarkdownAstRoot} from '@astryxdesign/core/Markdown/parser';
import {
  createMarkdownPlugin, isMarkdownExtensionNode, type MarkdownExtensionNode, type MarkdownExtensionRenderers,
  type MarkdownPluginEntry, type MarkdownTokenizerInput, type MarkdownTokenizeResult,
} from '@astryxdesign/core/Markdown/plugins';

const plugin = 'transcript-footnotes';
type Reference = MarkdownExtensionNode<typeof plugin, 'reference', {label: string; number?: number}, 'inline'>;
type Note = MarkdownExtensionNode<typeof plugin, 'note', {label: string; content: string; number?: number}, 'block'>;
export type FootnoteNode = Reference | Note;

const labelSpan = 1002; // 999 label characters plus [^ and ].
const definitionSpan = 64 * 1024;
const labelPattern = /^\[\^([^\s[\]\\]{1,999})\]/u;
const continuationIndent = /^(?: {4}| {0,3}\t)/;
const noMatch = {status: 'no-match'} as const;

function readLabel({source, offset, end}: MarkdownTokenizerInput) {
  return labelPattern.exec(source.slice(offset, Math.min(end, offset + labelSpan)));
}

function labelKey(label: string): string {
  return label.normalize('NFC').toLowerCase().normalize('NFC');
}

function tokenizeReference(input: MarkdownTokenizerInput): MarkdownTokenizeResult<Reference> {
  const match = readLabel(input);
  if (!match) return noMatch;
  const {source, offset, lineStart} = input;
  const end = offset + match[0].length;
  // A definition-shaped line that did not make a block (e.g. an empty note)
  // is not a reference to another definition of the same label.
  if (source[end] === ':' && /^ *$/.test(source.slice(lineStart, offset))) return noMatch;
  return {status: 'match', end, node: {
    type: 'extension', plugin, name: 'reference', display: 'inline', data: {label: match[1]},
  }};
}

function lineEnd(source: string, start: number): number {
  const newline = source.indexOf('\n', start);
  return newline === -1 ? source.length : newline;
}

function containsProtectedProbe(node: MarkdownAstNode, probe: string, inLink = false): boolean {
  if (node.type === 'inlineCode' || (inLink && node.type === 'text')) return node.value.includes(probe);
  if (node.type === 'image') return node.alt.includes(probe);
  return 'children' in node && node.children.some(child => containsProtectedProbe(child, probe, inLink || node.type === 'link'));
}

function insideProtectedInline({source, lineStart, end}: MarkdownTokenizerInput, contentStart: number): boolean {
  // Block extensions can interrupt a paragraph, but not a multiline inline
  // code span, link label or image description. Ask the stock parser whether
  // the candidate is inside one rather than duplicating its delimiter rules.
  if (lineStart === 0) return false;
  const previousStart = source.lastIndexOf('\n', lineStart - 2) + 1;
  if (source.slice(previousStart, lineStart - 1).trim() === '') return false;
  const before = source.slice(Math.max(0, lineStart - definitionSpan), lineStart);
  const after = source.slice(contentStart, end);
  if (!(before.includes('`') && after.includes('`')) && !(before.includes('[') && after.includes(']'))) return false;
  let probe = '\uE000';
  if (before.includes(probe) || after.includes(probe)) {
    const characters = new Set(before + after);
    for (let code = 0xE001; characters.has(probe); code++) probe = String.fromCodePoint(code);
  }
  return containsProtectedProbe(parseMarkdownAst(before + source.slice(lineStart, contentStart) + probe + after), probe);
}

function tokenizeDefinition(input: MarkdownTokenizerInput): MarkdownTokenizeResult<Note> {
  const match = readLabel(input);
  if (!match) return noMatch;
  const {source, lineStart, offset, end} = input;
  const colon = offset + match[0].length;
  if (source[colon] !== ':' || !/^ {0,3}$/.test(source.slice(lineStart, offset))) return noMatch;

  const atSpanLimit = end - offset === definitionSpan;
  let last = lineEnd(source, colon + 1);
  if (last === end && atSpanLimit) return noMatch;
  const firstLine = source.slice(colon + 1, last).replace(/^[ \t]+/, '');
  const lines = firstLine.trim() ? [firstLine] : [];
  let contentLines = lines.length;
  for (let start = last + 1; start < end;) {
    const stop = lineEnd(source, start);
    const line = source.slice(start, stop);
    const indent = continuationIndent.exec(line);
    const blank = line.trim() === '';
    if (!blank && !indent) break;
    if (stop === end && atSpanLimit) return noMatch;
    lines.push(indent ? line.slice(indent[0].length) : line);
    if (!blank) {
      last = stop;
      contentLines = lines.length;
    }
    start = stop + 1;
  }
  if (contentLines === 0 || insideProtectedInline(input, colon + 1)) return noMatch;
  lines.length = contentLines; // Blank lines belong to the note only between its lines.
  return {status: 'match', end: last, node: {
    type: 'extension', plugin, name: 'note', display: 'block', data: {label: match[1], content: lines.join('\n')},
  }};
}

type Definition = {node: Note; number?: number};

function numberReferences(node: MarkdownAstRoot<MarkdownExtensionNode>, definitions: Map<string, Definition>, used: Definition[]): MarkdownAstRoot<MarkdownExtensionNode>;
function numberReferences(node: MarkdownAstNode, definitions: Map<string, Definition>, used: Definition[]): MarkdownAstNode;
function numberReferences(node: MarkdownAstNode, definitions: Map<string, Definition>, used: Definition[]): MarkdownAstNode {
  if (node.type === 'link') return node;
  if (isMarkdownExtensionNode<Reference>(node, plugin, 'reference')) {
    const definition = definitions.get(labelKey(node.data.label));
    if (!definition) return node;
    if (definition.number === undefined) {
      used.push(definition);
      definition.number = used.length;
    }
    // A changed extension is synthetic: authored provenance is valid only on
    // the original token and its original data.
    const reference: Reference = {type: 'extension', plugin, name: 'reference', display: 'inline',
      data: {label: node.data.label, number: definition.number}};
    return reference;
  }
  if (!('children' in node)) return node;
  let children: MarkdownAstNode[] | undefined;
  for (let index = 0; index < node.children.length; index++) {
    const child = node.children[index];
    const next = numberReferences(child, definitions, used);
    if (next !== child && !children) children = node.children.slice(0, index);
    children?.push(next);
  }
  // Replacing one inline reference with another preserves each parent's child types.
  return children ? {...node, children} as MarkdownAstNode : node;
}

function inheritedLinkDefinitions(document: MarkdownAstRoot<MarkdownExtensionNode>, source: string): string {
  // Core removes reply-wide link definitions before tokenizing blocks. They
  // are in the gaps between authored block ranges, not in the note's source.
  // Let Core recognize them again when Markdown renders the detached note.
  let previousEnd = 0;
  const definitions: string[] = [];
  const takeGap = (end: number) => {
    const gap = source.slice(previousEnd, end);
    if (/\S/.test(gap) && parseMarkdownAst(gap).children.length === 0) definitions.push(gap);
  };
  for (const block of document.children) {
    const {start, end} = block.position ?? {};
    if (start?.offset === undefined || end?.offset === undefined) return '';
    if (previousEnd < start.offset) takeGap(start.offset);
    previousEnd = end.offset;
  }
  takeGap(source.length);
  return definitions.length ? definitions.join('\n') + '\n\n' : '';
}

export function createTranscriptFootnotes(renderers: MarkdownExtensionRenderers<FootnoteNode>): MarkdownPluginEntry<FootnoteNode> {
  return createMarkdownPlugin<typeof plugin, FootnoteNode>({
    apiVersion: 1, name: plugin, parseKey: 'transcript-footnotes-v1', renderers,
    syntax: {
      inline: [{startsWith: ['[^'], maxSpan: labelSpan + 1, tokenize: tokenizeReference}],
      block: [{startsWith: ['[^'], maxSpan: definitionSpan, tokenize: tokenizeDefinition}],
    },
    transform(document, {source, display}) {
      if (display !== 'block') return document;
      let definitions: Map<string, Definition> | undefined;
      for (const node of document.children) {
        if (!isMarkdownExtensionNode<Note>(node, plugin, 'note')) continue;
        const {start, end} = node.position ?? {};
        // Stripping stock link definitions must not make disjoint raw lines
        // look like note continuations. Leave such a definition literal.
        if (start?.offset !== undefined && end?.offset !== undefined && node.source !== undefined) {
          let marker = start.offset;
          while (marker < start.offset + 3 && source[marker] === ' ') marker++;
          if (marker + node.source.length !== end.offset || !source.startsWith(node.source, marker)) continue;
        }
        const key = labelKey(node.data.label);
        definitions ??= new Map();
        if (!definitions.has(key)) definitions.set(key, {node});
      }
      if (!definitions) return document;
      const used: Definition[] = [];
      const numbered = numberReferences(document, definitions, used);
      if (used.length === 0) return document;
      const inherited = used.some(({node}) => node.data.content.includes('[')) ? inheritedLinkDefinitions(document, source) : '';
      const promoted = new Set(used.map(({node}) => node));
      const notes = used.map(({node, number}): Note => ({
        type: 'extension', plugin, name: 'note', display: 'block',
        data: {label: node.data.label, content: node.data.content.includes('[') ? inherited + node.data.content : node.data.content, number},
      }));
      return {...numbered, children: [
        ...numbered.children.filter(node => !isMarkdownExtensionNode<Note>(node, plugin, 'note') || !promoted.has(node)),
        ...notes,
      ]};
    },
  });
}
