"""Translate repository dependency declarations and the emitted CI plan to Lean's graph."""
from collections import defaultdict, deque
import json
import os
from pathlib import Path
import subprocess

import ci_electron as desktop
import ci_integrations as rust


def catalog(paths):
    return json.loads(subprocess.check_output([
        'node', '--import', 'tsx', '../tooling/verification/ci.ts',
    ], cwd=rust.ROOT / 'desktop', env={**os.environ, 'TSX_TSCONFIG_PATH': '../tooling/tsconfig.json'},
        input=json.dumps(paths), text=True, encoding='utf-8'))


def supported(check, platform):
    return 'platforms' not in check or ('win32' if platform == 'windows' else platform) in check['platforms']


def runtime_files(graph):
    files = set(graph['runtime'])
    return {platform: [check['file'] for check in graph['checks']
                       if check['file'] in files and supported(check, platform)] for platform in desktop.PLATFORMS}


class Certificate:
    def __init__(self, paths):
        self.paths = paths
        self.edges = defaultdict(set)
        self.tests = set()
        self.selected = set()

    def register(self, name, selected):
        self.tests.add(name)
        if selected:
            self.selected.add(name)

    def export(self):
        roots = ['file:' + path for path in self.paths] if self.paths is not None else sorted(self.tests)
        marked = set(roots)
        queue = deque(roots)
        while queue:
            for target in self.edges.get(queue.popleft(), ()):
                if target not in marked:
                    marked.add(target)
                    queue.append(target)
        return dict(roots=roots, edges=[(a, b) for a, targets in self.edges.items() for b in targets],
                    tests=sorted(self.tests), marked=sorted(marked), selected=sorted(self.selected))

    def desktop(self, graph, rows):
        linux = next((row for row in rows if row['platform'] == 'linux'), {})
        for job in ('typecheck', 'bundle'):
            self.register(job, linux.get(job))
        for path in self.paths or ():
            source = 'file:' + path
            if path in ('desktop/package.json', 'desktop/package-lock.json'):
                self.edges[source].update(('typecheck', 'bundle'))
            if path == 'desktop/tsconfig.json':
                self.edges[source].add('typecheck')
            if not path.startswith(('desktop/app/', 'desktop/ui/', 'desktop/assets/', 'desktop/features/')):
                continue
            parts = path.split('/', 4)
            if len(parts) == 5 and parts[1] == 'features' and parts[3] in ('native', 'verify'):
                continue
            if path.endswith(('.tsx', '.ts')):
                self.edges[source].add('typecheck')
            if not path.endswith(('.test.ts', '.test.tsx')):
                self.edges[source].add('bundle')
        adjacency = defaultdict(set)
        for source, target in graph['edges']:
            self.edges['file:' + source].add('file:' + target)
            adjacency[source].add(target)
        native_files = {check['file'] for check in graph['checks'] if check['tier'] == 'native'}
        unreviewed = native_files - desktop.INPUTS.keys()
        native_roots = defaultdict(set)
        for path in self.paths or ():
            reached = {path}
            queue = deque(reached)
            while queue:
                for consumer in adjacency.get(queue.popleft(), ()):
                    if consumer not in reached:
                        reached.add(consumer)
                        queue.append(consumer)
            reviewed = {file for file, inputs in desktop.INPUTS.items() if any(
                path == p or (p.endswith('/') and path.startswith(p)) for p in inputs)}
            required = reached & native_files
            if reviewed:
                required.update(reviewed | unreviewed)
            for file in required:
                native_roots[file].add(path)
        for platform in desktop.PLATFORMS:
            row = next((r for r in rows if r['platform'] == platform), {})
            unit_files = set(row.get('unit_files', ()))
            runtime = set(row.get('runtime_files', ()))
            native = row.get('native', 'none')
            for check in graph['checks']:
                if not supported(check, platform):
                    continue
                file = check['file']
                name = platform + ':' + file
                if check['tier'] != 'native':
                    self.edges['file:' + file].add(name)
                if check['tier'] == 'unit':
                    enabled = row.get('units') and (not row.get('base') or file in unit_files)
                elif check['tier'] == 'native':
                    enabled = row.get('addon') and (native == 'full' or file.removeprefix('desktop/') in native.split())
                    for path in native_roots[file]:
                        if desktop.binding_supported(path, platform):
                            self.edges['file:' + path].add(name)
                    self.edges['addon:' + platform].add(name)
                else:
                    enabled = row.get('smoke') and row.get('bundle') and row.get('addon') and file in runtime
                    if check['id'] == 'usage.quota':
                        for source in desktop.QUOTA_INPUTS:
                            self.edges['file:' + source].add(name)
                self.register(name, enabled)

    def backend(self, metadata, registry, jobs, plan):
        root = Path(metadata['workspace_root'])
        packages = {Path(pkg['manifest_path']).parent: pkg['name'] for pkg in metadata['packages']}
        behaviors, reviews = rust.behavior_reviews(registry, packages)
        partial = None if plan == 'full' else json.loads(plan)
        def runs(kind, name):
            return 'rust' in jobs and (partial is None or name in partial[kind])
        sources = {Path(t['src_path']).relative_to(root).as_posix(): f"{pkg['name']}:{t['name']}"
                   for pkg in metadata['packages'] for t in pkg['targets'] if 'test' in t['kind']}
        rust.check_targets(registry.keys(), set(sources.values()))
        for package in packages.values():
            self.register('unit:' + package, runs('packages', package))
        for key in registry:
            self.register('integration:' + key, runs('targets', key))
            self.edges['integration:' + key].add('unit:' + key.split(':')[0])
        groups = defaultdict(set)
        for path in self.paths or ():
            source = 'file:' + path
            if path.startswith('netd/') or path in ('go.work', 'go.work.sum'):
                self.edges[source].add('go')
            if path in ('crates/omgui-theme/tools/astryx-tokens.mjs', 'crates/omgui-theme/src/astryx.rs',
                        'desktop/package.json', 'desktop/package-lock.json'):
                self.edges[source].add('theme')
            explicit = {key for key, entry in registry.items() if any(
                path == p or (p.endswith('/') and path.startswith(p)) for p in entry.get('inputs', []))}
            inferred = {key for key, entry in registry.items() if path in entry.get('inferred', [])}
            if path in sources:
                explicit.add(sources[path])
            self.edges[source].update('integration:' + key for key in explicit | inferred)
            if path == 'crates/omgui-bus/tests/fixtures/journal/s/journal.loaj':
                self.edges[source].add('unit:omgui-app-node')
            if path == 'crates/omgui-harness/fixtures/opencode/native.json':
                self.edges[source].add('unit:omgui-p2p')
            file = root / path
            owner = next((p for p in file.parents if p in packages), None)
            if owner is None or not rust.rust_input(path):
                continue
            package = packages[owner]
            if file.relative_to(owner).parts[0] in ('tests', 'fixtures'):
                self.edges[source].add('unit:' + package)
                if path not in sources:
                    self.edges[source].update('integration:' + key for key, entry in registry.items()
                                              if key.startswith(package + ':') and (not explicit or 'covers' not in entry))
            else:
                groups[package, behaviors.get(file), not desktop.required(path)].add(source)
        for index, ((package, behavior, shared), roots) in enumerate(groups.items()):
            build = f'build:{index}:'
            test = f'test:{index}:'
            for source in roots:
                self.edges[source].add(build + package)
            for pkg in metadata['packages']:
                name = pkg['name']
                self.edges[build + name].add(test + name)
                self.edges[test + name].add('unit:' + name)
                for dep in pkg['dependencies']:
                    if dep.get('path'):
                        dependency = packages[Path(dep['path'])]
                        self.edges[build + dependency].add((test if dep['kind'] == 'dev' else build) + name)
            if shared:
                self.edges[build + 'omgui-app-node'].update('addon:' + p for p in desktop.PLATFORMS)
            for key, entry in registry.items():
                uses = reviews.get((package, key))
                if not behavior or uses is None or behavior in uses:
                    self.edges[test + key.split(':')[0]].add('integration:' + key)
                for helper in entry.get('helpers', []):
                    self.edges[build + helper].add('integration:' + key)
        for job in ('go', 'theme'):
            self.register(job, job in jobs)
