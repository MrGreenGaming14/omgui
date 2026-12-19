import type {
  BlockNodeWithMath, InlineNodeWithMath, MarkdownAstBlockContent, MarkdownAstExtensionNode, MarkdownAstPhrasingContent,
} from '@astryxdesign/core/Markdown/parser';
import {imagePreviewPath} from '../../images/shared/api';
import {previewableReference} from '../../surfaces/shared/api';

export type PreviewItem = {url: string; label: string; image: boolean};

const separator = /^[\s.,·]*$/u;

function previewable(url: string): boolean {
  return previewableReference(url, previewableImage);
}

function previewableImage(url: string): boolean {
  const path = imagePreviewPath(url);
  return path !== 'disallowed' && path !== 'unsupported';
}

function item(url: string, label: string, image: boolean): PreviewItem | undefined {
  return previewable(url) ? {url, label, image} : undefined;
}

type Piece = PreviewItem | null | undefined;

function collect<Child>(children: readonly Child[], piece: (child: Child) => Piece) {
  const items: PreviewItem[] = [];
  for (const child of children) {
    const found = piece(child);
    if (found === undefined) return undefined;
    if (found) items.push(found);
  }
  return items.length ? items : undefined;
}

function astPiece(child: MarkdownAstPhrasingContent<MarkdownAstExtensionNode>): Piece {
  switch (child.type) {
    case 'break': return null;
    case 'text': return separator.test(child.value) ? null : undefined;
    case 'image': return item(child.url, child.alt, true);
    case 'link': {
      const text = child.children[0];
      return child.children.length === 1 && text.type === 'text' ? item(child.url, text.value, false) : undefined;
    }
  }
  return undefined;
}

function settledPiece(child: InlineNodeWithMath): Piece {
  switch (child.type) {
    case 'break': return null;
    case 'text': return separator.test(child.content) ? null : undefined;
    case 'image': return item(child.src, child.alt, true);
    case 'link': {
      const text = child.children[0];
      return child.children.length === 1 && text.type === 'text' ? item(child.href, text.content, false) : undefined;
    }
  }
  return undefined;
}

function blockPreviews(node: MarkdownAstBlockContent<MarkdownAstExtensionNode>): PreviewItem[] | undefined {
  if (node.type === 'image') {
    const found = item(node.url, node.alt, true);
    return found && [found];
  }
  return node.type === 'paragraph' ? collect(node.children, astPiece) : undefined;
}

export function mayGroupPreviews(text: string): boolean {
  const first = text.indexOf('](');
  return first !== -1 && text.includes('](', first + 2) || text.includes(']:');
}

export function isSettledPreview(node: BlockNodeWithMath): boolean {
  if (node.type === 'image') return previewable(node.src);
  return node.type === 'paragraph' && collect(node.children, settledPiece) !== undefined;
}

export function groupPreviews<Node extends MarkdownAstBlockContent<MarkdownAstExtensionNode>, Group>(
  nodes: readonly Node[], group: (items: PreviewItem[]) => Group,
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
    const found = blockPreviews(node);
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
