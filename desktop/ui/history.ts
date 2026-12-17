export function historyFilter<T>(key: (row: T) => string, searchable: (row: T) => string) {
  return (rows: readonly T[], query: string, pins: ReadonlySet<string> | null): T[] => {
    const terms = query.toLocaleLowerCase().match(/\S+/g);
    const matching = terms ? rows.filter(row => {
      const text = searchable(row).toLocaleLowerCase();
      return terms.every(term => text.includes(term));
    }) : rows.slice();
    if (pins?.size) matching.sort((a, b) => Number(pins.has(key(b))) - Number(pins.has(key(a))));
    return matching;
  };
}

export function formatRelativeTime(timestampMs: number, nowMs: number): string {
  if (!Number.isFinite(timestampMs) || timestampMs <= 0) return 'unknown time';
  const seconds = Math.max(0, Math.floor((nowMs - timestampMs) / 1_000));
  if (seconds < 45) return 'just now';
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h ago`;
  const days = Math.floor(hours / 24);
  if (days < 30) return `${days}d ago`;
  const months = Math.floor(days / 30);
  if (months < 12) return `${months}mo ago`;
  const years = Math.floor(months / 12);
  return `${years}y ago`;
}
