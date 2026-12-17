import type {
  BlockNodeWithMath, InlineNodeWithMath, MarkdownAstBlockContent, MarkdownAstExtensionNode, MarkdownAstPhrasingContent,
} from '@astryxdesign/core/Markdown/parser';
import {isRasterLink, localImagePath} from '../shared/localImage';
import {resolveSurfaceTarget} from '../../surfaces/shared/api';

export type PreviewItem = {url: string; label: string; image: boolean};

const separator = /^[\s.,·]*$/u;

const surfaceOptions = {isRasterLink};

function previewable(url: string, windows: boolean): boolean {
  const target = resolveSurfaceTarget(url, surfaceOptions);
  if (target) return target.kind !== 'url';
  if (!isRasterLink(url)) return false;
  const path = localImagePath(url, windows);
  return path !== 'disallowed' && path !== 'unsupported';
}

function item(url: string, label: string, image: boolean, windows: boolean): PreviewItem | undefined {
  return previewable(url, windows) ? {url, label, image} : undefined;
}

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

function blockPreviews(node: MarkdownAstBlockContent<MarkdownAstExtensionNode>, windows: boolean): PreviewItem[] | undefined {
  if (node.type === 'image') {
    const found = item(node.url, node.alt, true, windows);
    return found && [found];
  }
  return node.type === 'paragraph' ? collect(node.children, astPiece, windows) : undefined;
}

export function mayGroupPreviews(text: string): boolean {
  const first = text.indexOf('](');
  return first !== -1 && text.includes('](', first + 2) || text.includes(']:');
}

export function isSettledPreview(node: BlockNodeWithMath, windows: boolean): boolean {
  if (node.type === 'image') return previewable(node.src, windows);
  return node.type === 'paragraph' && collect(node.children, settledPiece, windows) !== undefined;
}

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
