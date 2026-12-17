import {findNode, type LayoutState, type Tree} from './layout';

function collectActive(node: Tree, ids: string[]): void {
  if (node.type === 'pane') {
    if (!ids.includes(node.active)) ids.push(node.active);
    return;
  }
  collectActive(node.first, ids);
  collectActive(node.second, ids);
}

export function shownTileIds(layout: LayoutState | undefined): string[] {
  if (!layout) return [];
  if (layout.maximized !== null) {
    const pane = findNode(layout.root, layout.maximized);
    return pane?.type === 'pane' ? [pane.active] : [];
  }
  const ids: string[] = [];
  collectActive(layout.root, ids);
  return ids;
}
