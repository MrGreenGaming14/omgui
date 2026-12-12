import type {SessionSections} from './history';

function visibleSessionIds({pinned, projects, recent}: SessionSections): string[] {
  const ids: string[] = [];
  for (const row of pinned) ids.push(row.id);
  for (const {open, rows} of projects) {
    if (!open) continue;
    for (const row of rows) ids.push(row.id);
  }
  for (const row of recent) ids.push(row.id);
  return ids;
}

/** Returns the next visible sidebar session ID, wrapping from the end to the start. */
export function nextVisibleSession(sections: SessionSections, selection: string | null): string | undefined {
  const ids = visibleSessionIds(sections);
  if (!ids.length) return undefined;
  const index = selection === null ? -1 : ids.indexOf(selection);
  const next = index >= 0 ? ids[(index + 1) % ids.length] : ids[0];
  return next !== selection ? next : undefined;
}

/** Returns the first visible sidebar session ID, or undefined when there is none or it is already selected. */
export function firstVisibleSession({pinned, projects, recent}: SessionSections, selection: string | null): string | undefined {
  let first = pinned[0]?.id;
  for (const {open, rows} of projects) {
    if (first !== undefined) break;
    if (open) first = rows[0]?.id;
  }
  first ??= recent[0]?.id;
  return first !== selection ? first : undefined;
}

/** Returns the first session ID of the next or previous non-empty sidebar project group. */
export function stepProjectSession(
  {projects}: SessionSections,
  selection: string | null,
  forward: boolean,
): string | undefined {
  const count = projects.length;
  if (!count) return undefined;
  const current = projects.findIndex(entry => entry.active);
  const step = forward ? 1 : -1;
  const start = current >= 0 ? current : forward ? -1 : 0;
  for (let offset = 1; offset <= count; offset++) {
    const index = ((start + offset * step) % count + count) % count;
    const first = projects[index].rows[0]?.id;
    if (first !== undefined) return first !== selection ? first : undefined;
  }
  return undefined;
}
