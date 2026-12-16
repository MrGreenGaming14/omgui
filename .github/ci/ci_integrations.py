"""Backend integration contracts. Target IDs are Cargo package:test pairs."""
from collections import defaultdict, deque
from functools import cache
import json
from pathlib import Path
import re
import subprocess
import sys

REGISTRY = Path(__file__).resolve().with_name('integration-tests.json')
BEHAVIORS = REGISTRY.with_name('integration-behaviors.json')
ROOT = REGISTRY.parents[2]
ADDON_DIR = 'desktop/addon'
RUST_PREFIXES = ('crates/', ADDON_DIR + '/')

def rust_input(path):
    return path.startswith(RUST_PREFIXES) and path not in {
        ADDON_DIR + '/test.mjs', ADDON_DIR + '/build.mjs', 'crates/omgui-theme/tools/astryx-tokens.mjs',
    }

def inventory(registry=REGISTRY, metadata=None):
    tests = {}
    for entry in json.loads(registry.read_text(encoding='utf-8')):
        key = entry['id']
        unknown = entry.keys() - {'id', 'covers', 'inputs', 'helpers', 'requires', 'always'}
        if unknown or key in tests or not entry['covers'].strip():
            raise ValueError(f'Invalid or duplicate integration registration: {key} (unknown fields: {unknown})')
        for field in ('inputs', 'helpers'):
            if field in entry and not isinstance(entry[field], list):
                raise ValueError(f'{key}: {field} must be a list')
        if 'always' in entry and not entry['always'].strip():
            raise ValueError(f'{key}: always requires a reason')
        for path in entry.get('inputs', []):
            relative = Path(path)
            source = ROOT / relative
            if (not path or relative.is_absolute() or '..' in relative.parts or
                    relative.as_posix() != path.removesuffix('/') or
                    not (source.is_dir() if path.endswith('/') else source.is_file())):
                raise ValueError(f'{key}: missing or invalid input {path!r} (directories end in /)')
        tests[key] = entry
    if metadata is None:
        metadata = workspace()
    for key, paths in inferred_inputs(metadata):
        entry = tests.setdefault(key, {'id': key})
        if paths:
            entry['inferred'] = paths
    return tests

def inferred_inputs(metadata):
    root = Path(metadata['workspace_root'])
    for package in metadata['packages']:
        for target in package['targets']:
            if 'test' not in target['kind']:
                continue
            source = Path(target['src_path'])
            paths = set()
            for match in re.finditer(r'\binclude(?:_str|_bytes)?!\s*\(\s*"([^"\\]+)"', source.read_text(encoding='utf-8')):
                path = (source.parent / match[1]).resolve()
                if path.is_relative_to(root) and path.is_file():
                    paths.add(path.relative_to(root).as_posix())
            yield f"{package['name']}:{target['name']}", sorted(paths)

def readers(tests, path):
    for key, entry in tests.items():
        if path in entry.get('inferred', ()) or declared(entry, path):
            yield key

def declared(entry, path):
    return any(path == p or (p.endswith('/') and path.startswith(p)) for p in entry.get('inputs', ()))

@cache
def workspace():
    return json.loads(subprocess.check_output(
        ['cargo', 'metadata', '--format-version=1', '--locked', '--no-deps'], cwd=ROOT, encoding='utf-8'))

def build_dependencies(packages, start):
    """Local normal and build dependencies, including optional and non-host targets."""
    chains = {start: packages[start]['name']}
    pending = [start]
    while pending:
        directory = pending.pop()
        for dep in packages[directory]['dependencies']:
            if dep['kind'] == 'dev' or not dep.get('path'):
                continue
            child = Path(dep['path'])
            if child not in chains:
                chains[child] = f"{dep['name']} → {chains[directory]}"
                pending.append(child)
    return chains

def check_targets(expected, actual):
    if missing := actual - expected:
        raise ValueError(f'Unregistered integration targets: {sorted(missing)}. Update {REGISTRY.name}')
    if stale := expected - actual:
        raise ValueError(f'Stale or missing integration targets: {sorted(stale)}. Check {REGISTRY.name}')

def behavior_reviews(tests, packages, registry=BEHAVIORS):
    """Only exact source files and explicitly reviewed targets may narrow Cargo's result."""
    by_path = {}
    reviewed = {}
    directories = {name: path for path, name in packages.items()}
    for package, contract in json.loads(registry.read_text(encoding='utf-8')).items():
        if package not in directories:
            raise ValueError(f'Unknown behavior package: {package}')
        source = directories[package] / 'src'
        groups = contract['files']
        for group, files in groups.items():
            if not group or not isinstance(files, list) or not files:
                raise ValueError(f'{package}: expected source files for {group!r}')
            for file in files:
                path = source / file
                if (not path.is_relative_to(source) or '..' in path.parts or not path.is_file()
                        or path in by_path):
                    raise ValueError(f'{package}: invalid or duplicate behavior source {file}')
                by_path[path] = group
        covered = set()
        for review in contract['reviews']:
            if not review['why'].strip() or not isinstance(review['uses'], list) or not review['targets']:
                raise ValueError(f'{package}: incomplete behavior review')
            uses = set(review['uses'])
            if unknown := uses - groups.keys():
                raise ValueError(f'{package}: unknown behaviors {sorted(unknown)}')
            for target in review['targets']:
                if target not in tests or (package, target) in reviewed:
                    raise ValueError(f'{package}: invalid or duplicate behavior review for {target}')
                reviewed[package, target] = uses
                if target.startswith(package + ':'):
                    covered.update(uses)
        if missing := groups.keys() - covered:
            raise ValueError(f'{package}: behaviors with no owning test: {sorted(missing)}')
    return by_path, reviewed

def affected_packages(changed, consumers, dev_consumers):
    """Expand production roots in place; dev edges only affect the consumer's own tests."""
    queue = deque(changed)
    affected = dict(changed)
    while queue:
        package = queue.popleft()
        for consumer in sorted(dev_consumers[package]):
            affected.setdefault(consumer, f'{changed[package]} → {consumer} (dev)')
        for consumer in sorted(consumers[package] - changed.keys()):
            changed[consumer] = f'{changed[package]} → {consumer}'
            affected[consumer] = changed[consumer]
            queue.append(consumer)
    return affected

def select(tests, metadata, paths, skipped=None):
    """Return integration reasons and test packages. None means the whole workspace."""
    root = Path(metadata['workspace_root'])
    packages = {Path(pkg['manifest_path']).parent: pkg['name'] for pkg in metadata['packages']}
    sources = {}
    consumers = defaultdict(set)
    dev_consumers = defaultdict(set)
    unmapped = None
    for pkg in metadata['packages']:
        for target in pkg['targets']:
            if 'test' in target['kind']:
                key = f"{pkg['name']}:{target['name']}"
                sources[key] = Path(target['src_path']).relative_to(root).as_posix()
        for dep in pkg['dependencies']:
            if dep.get('path'):
                owner = packages.get(Path(dep['path']))
                if owner is None:
                    unmapped = dep['path']
                    continue
                edges = dev_consumers if dep['kind'] == 'dev' else consumers
                edges[owner].add(pkg['name'])
    check_targets(tests.keys(), sources.keys())
    behaviors, reviewed = behavior_reviews(tests, packages)
    names = set(packages.values())
    for key, entry in tests.items():
        if unknown := set(entry.get('helpers', [])) - names:
            raise ValueError(f'{key}: unknown runtime helpers {sorted(unknown)}')

    if unmapped:
        return dict.fromkeys(tests, f'unmapped Cargo dependency: {unmapped}'), None
    if paths is None:
        return dict.fromkeys(tests, 'full run'), None

    selected = {key: entry['always'] for key, entry in tests.items() if 'always' in entry}
    changed = {}
    units = set()
    scoped = defaultdict(set)
    for path in paths:
        inputs = set(readers(tests, path))
        inputs.update(key for key, source in sources.items() if source == path)
        for key in inputs:
            selected[key] = path
        if path == 'crates/omgui-bus/tests/fixtures/journal/s/journal.loaj':
            units.add('omgui-app-node')
        if path == 'crates/omgui-harness/fixtures/opencode/native.json':
            units.add('omgui-p2p')
        if not rust_input(path):
            continue
        directory = (root / path).parent
        while directory != root and directory not in packages:
            directory = directory.parent
        if directory not in packages or Path(path).name in ('Cargo.toml', 'Cargo.lock', 'build.rs'):
            return dict.fromkeys(tests, f'build or unowned input: {path}'), None
        owner = packages[directory]
        relative = (root / path).relative_to(directory).as_posix()
        if relative.startswith(('tests/', 'fixtures/')):
            units.add(owner)
            if path not in sources.values():
                explicit = any(declared(tests[key], path) for key in inputs)
                for key, entry in tests.items():
                    if key.startswith(owner + ':') and (not explicit or 'covers' not in entry):
                        selected.setdefault(key, f'shared test input: {path}')
        elif behavior := behaviors.get(root / path):
            scoped[owner].add(behavior)
        else:
            changed[owner] = owner

    affected = affected_packages(changed, consumers, dev_consumers)
    units.update(affected)
    for key, entry in tests.items():
        owner = key.split(':')[0]
        if owner in affected:
            selected.setdefault(key, affected[owner])
        for helper in entry.get('helpers', []):
            if helper in changed:
                selected.setdefault(key, f'runtime helper: {changed[helper]}')

    for package, groups in scoped.items():
        if package in changed:
            continue
        reason = f'{package}: {", ".join(sorted(groups))}'
        roots = {package: reason}
        impacted = affected_packages(roots, consumers, dev_consumers)
        units.update(impacted)
        for key, entry in tests.items():
            if key in selected:
                continue
            if any(helper in roots for helper in entry.get('helpers', [])):
                selected[key] = f'runtime helper: {reason}'
                continue
            owner = key.split(':')[0]
            if owner not in impacted:
                continue
            uses = reviewed.get((package, key))
            if uses is None or not uses.isdisjoint(groups):
                selected[key] = impacted[owner]
            elif skipped is not None:
                skipped.setdefault(key, []).append(reason)

    names = {key.split(':')[1] for key in selected}
    for key in tests:
        if key.split(':')[1] in names:
            selected.setdefault(key, 'shared Cargo target name')
    units.update(key.split(':')[0] for key in selected)
    return selected, units

def build_plan(tests, plan, metadata):
    """Reject a partial or stale plan as a whole, including its helper decisions."""
    if plan and plan != 'full':
        try:
            data = json.loads(plan)
        except json.JSONDecodeError:
            data = None
        if isinstance(data, dict):
            packages, targets = data.get('packages'), data.get('targets')
            known = {pkg['name'] for pkg in metadata['packages']}
            if (isinstance(packages, list) and packages and isinstance(targets, list)
                    and all(isinstance(p, str) and p in known for p in packages)
                    and all(isinstance(t, str) and t in tests and t.split(':')[0] in packages for t in targets)):
                return set(packages), set(targets)
        print('Invalid Rust selection; building the whole workspace', file=sys.stderr)
    return None, set(tests)

def windows_targets(targets, metadata):
    """Only skip an explicit whole-crate gate, never a cfg on individual cases."""
    excluded = set()
    for pkg in metadata['packages']:
        for target in pkg['targets']:
            key = f"{pkg['name']}:{target['name']}"
            if 'test' not in target['kind'] or key not in targets:
                continue
            with Path(target['src_path']).open(encoding='utf-8') as source:
                first = next((line.strip() for line in source if line.strip() and not line.startswith('//!')), '')
            if first in ('#![cfg(unix)]', '#![cfg(target_os = "linux")]'):
                excluded.add(key)
    enabled = {key.split(':')[1] for key in targets - excluded}
    return {key for key in targets if key.split(':')[1] in enabled}

def runtime_requirements(tests, packages, targets):
    return {
        'netd': packages is None or 'omgui-p2p' in packages or any(
            'netd/' in tests[key].get('inputs', ()) for key in targets),
        'stub': any('omgui-sandbox-stub' in tests[key].get('helpers', ()) for key in targets),
        'omp': 'omgui-mcp:mcp' in targets,
        'integrations': bool(targets),
    }

if __name__ == '__main__':
    metadata = json.loads(subprocess.check_output([
        'cargo', 'metadata', '--format-version=1', '--no-deps', '--offline', '--locked', '--manifest-path', sys.argv[1],
    ]))
    metadata['fixtures'] = dict(inferred_inputs(metadata))
    json.dump(metadata, sys.stdout)
