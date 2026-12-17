import type {ProfileButtonContext} from '../../profiles/shared/api';
import {shownTileIds, type LayoutState} from '../../tiling/shared/api';

interface ButtonContextInput {
  session: string | null;
  busy: boolean;
  project: string | null;
  profile: string;
  theme: string;
  layout: LayoutState | undefined;
  draft: string;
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
