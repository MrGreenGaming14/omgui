import type {UnavailableUserTile} from '../shared/api';

export interface UnavailableTileProps {
  id: string;
  missing?: UnavailableUserTile;
  status: 'loading' | 'error' | 'ready';
  last: boolean;
  retry(): void;
  manage(): void;
  remove?: () => void;
}
