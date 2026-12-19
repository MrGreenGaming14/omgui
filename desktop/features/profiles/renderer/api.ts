import type {BarEditInput, CreateProfileInput, ProfileBar, ProfileButton, ProfilesSnapshot, SaveButtonInput} from '../shared/api';

export interface ProfileEditor {
  snapshot?: ProfilesSnapshot;
  error?: string;
  loading: boolean;
  busy: boolean;
  notice?: string;
  setError(message: string): void;
  refresh(): Promise<void>;
  createProfile(input: CreateProfileInput, created: (slug: string) => void | Promise<void>): Promise<void>;
  saveButton(input: SaveButtonInput, saved: (button: ProfileButton, bars: ProfileBar[]) => void): Promise<void>;
  deleteButton(id: string, deleted: () => void): Promise<void>;
  editBar(input: BarEditInput, edited?: () => void): Promise<void>;
}
