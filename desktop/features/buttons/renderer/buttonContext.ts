import type {ProfileButtonContext} from '../../profiles/shared/api';
import type {Tile} from '../../tiling/shared/api';

interface ButtonContextInput {
  session: string | null;
  busy: boolean;
  project: string | null;
  profile: string;
  theme: string;
  tiles: readonly Tile[];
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
    tiles: input.tiles,
    draft: input.draft,
  };
}
