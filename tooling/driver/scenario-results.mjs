export function scenarioResults(paths, active, message) {
  const current = paths.findIndex((_, index) => String(index) === active);
  return paths.map((check, index) => {
    if (current === -1) return {check, status: 'failed', message: paths.length > 1 ? `Group failed: ${message}` : message};
    if (index === current) return {check, status: 'failed', message};
    return {check, status: 'skipped', message: index < current ? 'Group invariants not verified' : 'Earlier check failed in this group'};
  });
}
