import {readFileSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
import {discover, select} from './catalog.ts';
import {consumersOf} from './graph.ts';

const paths: string[] | null = JSON.parse(readFileSync(0, 'utf8'));
const catalog = discover(fileURLToPath(new URL('../../', import.meta.url)));
const checks = catalog.checks.filter(check => check.tier !== 'static');
const units = select(catalog, {tiers: ['unit'], affected: paths ?? undefined}).map(check => check.file);
const reached = new Set<string>();
for (const path of paths ?? []) {
  for (const file of consumersOf(catalog.graph, path)) reached.add(file);
}
const runtime = checks.filter(check => (check.tier === 'runtime' || check.tier === 'lifecycle') &&
  (!paths || reached.has(check.file))).map(check => check.file);
const edges: [string, string][] = [];
const directories = new Set<string>();
for (const [source, consumers] of catalog.graph.reverse) {
  if (source.endsWith('/')) directories.add(source);
  for (const file of consumers) edges.push([source, file]);
}
for (const file of new Set([...paths ?? [], ...catalog.graph.reverse.keys(), ...edges.map(edge => edge[1])])) {
  for (let slash = file.indexOf('/'); slash !== -1; slash = file.indexOf('/', slash + 1)) {
    const dir = file.slice(0, slash + 1);
    if (dir !== file && directories.has(dir)) edges.push([file, dir]);
  }
}
process.stdout.write(JSON.stringify({checks, edges, units, runtime}));
