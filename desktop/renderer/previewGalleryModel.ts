import type {
  BlockNodeWithMath, InlineNodeWithMath, MarkdownAstBlockContent, MarkdownAstExtensionNode, MarkdownAstPhrasingContent,
} from '@astryxdesign/core/Markdown/parser';
import {isRasterLink, localImagePath} from '../shared/localImage';
import {surfaceTarget} from './surfaceTarget';

export type PreviewItem = {url: string; label: string; image: boolean};

// What models put between previews: spaces, line breaks, commas and dots.
const separator = /^[\s.,·]*$/u;

// A preview card shows a local file, a surface or a safe local image; never a
// web page, a remote image or a path the image reader refuses.
function previewable(url: string, windows: boolean): boolean {
  const target = surfaceTarget(url);
  if (target) return target.kind !== 'url';
  if (!isRasterLink(url)) return false;
  const path = localImagePath(url, windows);
  return path !== 'disallowed' && path !== 'unsupported';
}

function item(url: string, label: string, image: boolean, windows: boolean): PreviewItem | undefined {
  return previewable(url, windows) ? {url, label, image} : undefined;
}

// A preview, null for a separator, or undefined for anything else.
type Piece = PreviewItem | null | undefined;

function collect<Child>(children: readonly Child[], piece: (child: Child, windows: boolean) => Piece, windows: boolean) {
  const items: PreviewItem[] = [];
  for (const child of children) {
    const found = piece(child, windows);
    if (found === undefined) return undefined;
    if (found) items.push(found);
  }
  return items.length ? items : undefined;
}

function astPiece(child: MarkdownAstPhrasingContent<MarkdownAstExtensionNode>, windows: boolean): Piece {
  switch (child.type) {
    case 'break': return null;
    case 'text': return separator.test(child.value) ? null : undefined;
    case 'image': return item(child.url, child.alt, true, windows);
    case 'link': {
      const text = child.children[0];
      return child.children.length === 1 && text.type === 'text' ? item(child.url, text.value, false, windows) : undefined;
    }
  }
  return undefined;
}

function settledPiece(child: InlineNodeWithMath, windows: boolean): Piece {
  switch (child.type) {
    case 'break': return null;
    case 'text': return separator.test(child.content) ? null : undefined;
    case 'image': return item(child.src, child.alt, true, windows);
    case 'link': {
      const text = child.children[0];
      return child.children.length === 1 && text.type === 'text' ? item(child.href, text.content, false, windows) : undefined;
    }
  }
  return undefined;
}

/**
 * The previews of a top-level block made only of previews and separators: a
 * standalone image, or a paragraph of images and plain-label links. Prose,
 * formatting, nested links and other blocks return undefined.
 */
export function blockPreviews(node: MarkdownAstBlockContent<MarkdownAstExtensionNode>, windows: boolean): PreviewItem[] | undefined {
  if (node.type === 'image') {
    const found = item(node.url, node.alt, true, windows);
    return found && [found];
  }
  return node.type === 'paragraph' ? collect(node.children, astPiece, windows) : undefined;
}

/**
 * A cheap source check for whether a message can hold two previews: two
 * inline destinations, or a definition that reference-style images and links
 * resolve through. Ordinary text skips the grouping pass.
 */
export function mayGroupPreviews(text: string): boolean {
  const first = text.indexOf('](');
  return first !== -1 && text.includes('](', first + 2) || text.includes(']:');
}

/** The `blockPreviews` test for a settled block from the incremental parser. */
export function isSettledPreview(node: BlockNodeWithMath, windows: boolean): boolean {
  if (node.type === 'image') return previewable(node.src, windows);
  return node.type === 'paragraph' && collect(node.children, settledPiece, windows) !== undefined;
}

/**
 * Replaces each run of adjacent preview blocks holding two or more previews
 * with one group. A lone preview keeps its block. Returns undefined when
 * nothing was grouped.
 */
export function groupPreviews<Node extends MarkdownAstBlockContent<MarkdownAstExtensionNode>, Group>(
  nodes: readonly Node[], windows: boolean, group: (items: PreviewItem[]) => Group,
): (Node | Group)[] | undefined {
  const out: (Node | Group)[] = [];
  let run: Node[] = [];
  let items: PreviewItem[] = [];
  let grouped = false;
  function close() {
    if (!run.length) return;
    if (items.length > 1) {
      out.push(group(items));
      grouped = true;
    } else {
      out.push(...run);
    }
    run = [];
    items = [];
  }
  for (const node of nodes) {
    const found = blockPreviews(node, windows);
    if (found) {
      run.push(node);
      items.push(...found);
    } else {
      close();
      out.push(node);
    }
  }
  close();
  return grouped ? out : undefined;
}
