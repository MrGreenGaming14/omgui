export function scenarioResults(paths, active, message) {
  return paths.map((check, index) => {
    if (index < Number(active)) return {check, status: 'passed'};
    if (index > Number(active)) return {check, status: 'skipped', message: 'Earlier check failed in this group'};
    return {check, status: 'failed', message};
  });
}
