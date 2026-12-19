import {PINNED_COMPOSER_BAR} from '../shared/api';
import type {ProfileBar, ProfileButton, ProfilePlace, ProfileSummary} from '../shared/api';

export function copyProfileName(profiles: readonly ProfileSummary[], slug: string): string {
  const match = profiles.find(row => row.slug === slug);
  return `${match?.name ?? slug} copy`;
}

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
