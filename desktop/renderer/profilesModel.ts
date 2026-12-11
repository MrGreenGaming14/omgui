import type {ProfileBar, ProfileButton, ProfilePlace, ProfileSummary} from '../shared/profiles';

/** The composer bar the Rust app keeps visible in its compact composer. */
export const PINNED_COMPOSER_BAR = 'pinned';

export const BAR_PLACE_LABELS: Record<ProfilePlace, string> = {
  topbar: 'Topbar',
  composer: 'Composer',
  tile: 'Tile',
};

/** The Rust editor's ID derivation: lowercase ASCII words joined by hyphens. */
export function deriveControlId(label: string): string {
  return label
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter(Boolean)
    .join('-');
}

export function copyProfileName(profiles: readonly ProfileSummary[], slug: string): string {
  const match = profiles.find(row => row.slug === slug);
  return `${match?.name ?? slug} copy`;
}

export function buttonSourceKind(button: Pick<ProfileButton, 'steps' | 'script' | 'file'>): 'steps' | 'script' | 'file' {
  if (button.script !== null) return 'script';
  if (button.file !== null) return 'file';
  return 'steps';
}

export function buttonBarIds(bars: readonly ProfileBar[], buttonId: string): string[] {
  return bars.filter(bar => bar.buttons.includes(buttonId)).map(bar => bar.id);
}

export function unassignedButtons(bars: readonly ProfileBar[], buttons: readonly ProfileButton[]): ProfileButton[] {
  const assigned = new Set<string>();
  for (const bar of bars) {
    for (const id of bar.buttons) assigned.add(id);
  }
  return buttons.filter(button => !assigned.has(button.id));
}

/**
 * The buttons shown at `place`, in bar order. The pinned composer bar comes first, and a
 * button on several bars at the same place is shown once.
 */
export function placedButtons(bars: readonly ProfileBar[], buttons: readonly ProfileButton[], place: ProfilePlace): ProfileButton[] {
  const byId = new Map(buttons.map(button => [button.id, button]));
  const placed = bars.filter(bar => bar.place === place);
  if (place === 'composer') placed.sort((a, b) => Number(b.id === PINNED_COMPOSER_BAR) - Number(a.id === PINNED_COMPOSER_BAR));
  const seen = new Set<string>();
  const result: ProfileButton[] = [];
  for (const bar of placed) {
    for (const id of bar.buttons) {
      const button = byId.get(id);
      if (button && !seen.has(id)) {
        seen.add(id);
        result.push(button);
      }
    }
  }
  return result;
}
