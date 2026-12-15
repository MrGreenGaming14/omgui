import argparse
import json
import os
import posixpath
import subprocess
import sys
from pathlib import Path
from urllib.parse import unquote, urlsplit

LINT = Path(__file__).resolve().parent
ROOT = LINT.parent
SOURCE_SUFFIXES = {'.ts', '.tsx', '.mts', '.cts', '.js', '.jsx', '.mjs', '.cjs'}
TARGET_SUFFIXES = ('.ts', '.tsx', '.mts', '.mjs', '.js', '.cjs', '.css', '.json')
EXCLUDED = ('desktop/node_modules', 'desktop/dist', 'desktop/native')
NO_MODULE = 'file is outside every module; add it to lint/imports.json'


def in_tree(path, directory):
    return path == directory or path.startswith(directory + '/')


def excluded(path):
    return any(in_tree(path, directory) for directory in EXCLUDED)


def matches(pattern, parts):
    return len(parts) >= len(pattern) and all(want == '*' or want == actual for want, actual in zip(pattern, parts))


def module_of(path, modules):
    parts = path.split('/')
    for pattern, layer in modules:
        if matches(pattern, parts):
            return '/'.join(parts[:len(pattern)]), layer
    return None, None


def resolve(path, specifier, sources, root):
    target = posixpath.normpath(posixpath.join(posixpath.dirname(path), specifier))
    if target == '..' or target.startswith(('../', '/')):
        return None, False
    if excluded(target):
        return target, False
    candidate_path = root / target
    if candidate_path.is_dir():
        return target, True
    if not specifier.endswith('/'):
        if target in sources or candidate_path.is_file():
            return target, False
        for suffix in TARGET_SUFFIXES:
            candidate = target + suffix
            if candidate in sources or (root / candidate).is_file():
                return candidate, False
    if any(f'{target}/index{suffix}' in sources for suffix in TARGET_SUFFIXES):
        return target, True
    return None, False


def extract(sources):
    if not sources:
        return set(), []
    run = subprocess.run(['node', str(LINT / 'imports_js.mjs')], input=json.dumps(list(sources.items())),
                         capture_output=True, text=True, cwd=ROOT)
    if run.returncode:
        raise SystemExit(f'imports_js.mjs failed:\n{run.stderr}')
    result = json.loads(run.stdout)
    return set(result['builtinModules']), result['edges']


def scan(files, policy, root=ROOT):
    sources = dict(files)
    modules = [(tuple(pattern.split('/')), layer) for pattern, layer in policy['modules'].items()]
    allowed = {source: [tuple(pattern.split('/')) for pattern in targets] for source, targets in policy['allow'].items()}
    type_only_across = {tuple(pair) for pair in policy['typeOnlyAcross']}
    locations = {path: module_of(path, modules) for path in sources}
    problems = [(path, 1, NO_MODULE) for path, (module, _) in locations.items() if module is None]
    observed = {}
    builtins, edges = extract(sources)
    for path, line, specifier, type_only, url in edges:
        source, layer = locations[path]
        if source is None:
            continue
        if url:
            reference = urlsplit(specifier)
            if reference.scheme or reference.netloc or reference.path.startswith('/'):
                continue
            relative = unquote(reference.path) or posixpath.basename(path)
        elif specifier in ('.', '..') or specifier.startswith(('./', '../')):
            relative = specifier
        else:
            if (layer in {'renderer', 'web', 'shared'} and not type_only and '.test.' not in posixpath.basename(path)
                    and (specifier.startswith('node:') or specifier in builtins or specifier.split('/', 1)[0] == 'electron')):
                problems.append((path, line, f'{layer} cannot import runtime package {specifier!r}'))
            continue
        target_path, directory = resolve(path, relative, sources, root)
        if target_path is None:
            problems.append((path, line, f'import does not resolve: {specifier!r}'))
            continue
        if not in_tree(target_path, 'desktop') or excluded(target_path):
            continue
        target, target_layer = locations.get(target_path) or module_of(target_path, modules)
        if target is None:
            if not directory:
                problems.append((path, line, f'{target_path}: {NO_MODULE}'))
            continue
        if target_layer not in policy['layers'][layer] and not (type_only and (layer, target_layer) in type_only_across):
            problems.append((path, line, f'{layer} cannot import {target_layer}: {specifier!r} ({target})'))
        if source == target:
            continue
        if source.startswith('desktop/features/') and target.startswith(source.rsplit('/', 1)[0] + '/'):
            continue
        target_parts = target.split('/')
        observed.setdefault(source, set()).add(target)
        if not any(len(pattern) == len(target_parts) and matches(pattern, target_parts) for pattern in allowed.get(source, ())):
            problems.append((path, line, f'{source} cannot import {target}: {specifier!r} (not in allow)'))
    return sorted(problems), {source: sorted(targets) for source, targets in sorted(observed.items())}


def tracked():
    output = subprocess.run(['git', 'ls-files', '-z', '--cached', '--', 'desktop'], cwd=ROOT,
                            capture_output=True, check=True).stdout
    for path in dict.fromkeys(os.fsdecode(output).split('\0')):
        if not excluded(path) and Path(path).suffix in SOURCE_SUFFIXES and (ROOT / path).is_file():
            yield path, (ROOT / path).read_text(encoding='utf-8')


def main():
    parser = argparse.ArgumentParser(description='Check desktop import boundaries')
    parser.add_argument('--observed', action='store_true', help='print cross-module edges requiring allow entries')
    args = parser.parse_args()
    policy = json.loads((LINT / 'imports.json').read_text(encoding='utf-8'))
    problems, observed = scan(tracked(), policy)
    if args.observed:
        print(json.dumps(observed, indent=2))
        return 0
    annotate = os.environ.get('GITHUB_ACTIONS') == 'true'
    for path, line, message in problems:
        print(f'{path}:{line}: {message}')
        if annotate:
            print(f'::error file={path},line={line}::{message}')
    if problems:
        print(f'{len(problems)} problem(s) in {len({p for p, _, _ in problems})} file(s)', file=sys.stderr)
    return int(bool(problems))


if __name__ == '__main__':
    sys.exit(main())
