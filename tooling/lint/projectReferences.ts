export function assertProjectReference(from: string, to: string, source = from, target = to) {
  if (!to.startsWith('feature.') || to.endsWith('.contracts')) return;
  const feature = to.slice('feature.'.length);
  if (from === 'tests' && source.startsWith(`features/${feature}/`)) return;
  if ((from === 'app' || from === 'tests') && source.startsWith('app/') && target.endsWith('/wiring.ts')) return;
  throw new Error(`${source} references feature implementation ${target}; depend on ${to}.contracts instead`);
}
