import type {ProfileButtonContext} from '../../profiles/shared/profiles';
import type {LayoutState, Pane, Tree} from '../../tiling/shared/layout';

export interface ButtonContextInput {
  session: string | null;
  busy: boolean;
  project: string | null;
  profile: string;
  theme: string;
  layout: LayoutState | undefined;
  draft: string;
}

function collectActive(node: Tree, ids: string[]): void {
  if (node.type === 'pane') {
    if (!ids.includes(node.active)) ids.push(node.active);
    return;
  }
  collectActive(node.first, ids);
  collectActive(node.second, ids);
}

function findPane(node: Tree, id: string): Pane | undefined {
  if (node.type === 'pane') return node.id === id ? node : undefined;
  return findPane(node.first, id) ?? findPane(node.second, id);
}

export function shownTileIds(layout: LayoutState | undefined): string[] {
  if (!layout) return [];
  if (layout.maximized !== null) {
    const pane = findPane(layout.root, layout.maximized);
    return pane ? [pane.active] : [];
  }
  const ids: string[] = [];
  collectActive(layout.root, ids);
  return ids;
}

export function buildButtonContext(input: ButtonContextInput): ProfileButtonContext {
  return {
    session: input.session,
    busy: input.busy,
    project: input.project,
    cwd: '',
    profile: input.profile,
    theme: input.theme,
    tiles: shownTileIds(input.layout),
    draft: input.draft,
  };
}
