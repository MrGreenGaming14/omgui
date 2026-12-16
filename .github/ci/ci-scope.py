#!/usr/bin/env python3
"""Emit CI job flags for changed paths. Git input is NUL-delimited, including both sides of moves."""
import argparse
import html
import json
import os
import subprocess
import sys

import ci_classification as classification
import ci_electron as electron
import ci_integrations as integrations
import ci_reuse

ALL = {'rust', 'go', 'electron', 'theme'}
FULL_RUST = {
    '.github/workflows/ci.yml', '.github/workflows/ci-platform.yml', '.github/workflows/release.yml',
    '.github/workflows/ci-rust-backend.yml', '.github/ci/ci_backend.py',
    '.gitattributes', 'Cargo.toml', 'Cargo.lock', 'rust-toolchain', 'rust-toolchain.toml',
    '.github/ci/ci-rust.py', '.github/ci/integration-tests.json', '.github/ci/sccache-stats.sh',
    '.github/ci/integration-behaviors.json',
    'go.work', 'go.work.sum',
}

def global_input(path):
    return path in FULL_RUST or path.startswith(('.cargo/', '.config/', '.github/actions/rust/', '.github/actions/sccache/'))

def classify(paths, tests):
    jobs = set()
    for path in paths:
        if path in {'.github/workflows/ci.yml', '.gitattributes'}:
            return ALL.copy()
        if path == '.github/workflows/ci-platform.yml':
            jobs.update(('go', 'rust'))
        if path.startswith('netd/') or path in {'go.work', 'go.work.sum'}:
            jobs.add('go')
        if (integrations.rust_input(path) or global_input(path)
                or any(integrations.readers(tests, path))):
            jobs.add('rust')
        if path in {'desktop/package.json', 'desktop/package-lock.json',
                    'crates/omgui-theme/tools/astryx-tokens.mjs', 'crates/omgui-theme/src/astryx.rs'}:
            jobs.add('theme')
    return jobs

MANIFESTS = {'desktop/package.json', 'desktop/package-lock.json'}

def tooling_change(before, after):
    def split(manifest):
        scripts = {key: value for key, value in manifest.get('scripts', {}).items()
                   if key not in {'lint', 'lint:comments', 'lint:imports', 'test:tooling', 'omgui-dev'}}
        return manifest | {'scripts': scripts, 'devDependencies': {}}, manifest.get('devDependencies', {})

    def additions(old, new):
        return all(key in new and new[key] == value for key, value in old.items())

    for path in before:
        old, new = before[path], after[path]
        if path.endswith('package-lock.json'):
            if old.get('lockfileVersion') != 3 or (old | {'packages': {}}) != (new | {'packages': {}}):
                return False
            old, new = old['packages'], new['packages']
            if not additions({k: v for k, v in old.items() if k}, new):
                return False
            if any(not new[key].get('dev') or new[key].get('hasInstallScript')
                   for key in new.keys() - old.keys()):
                return False
            old, new = old[''], new['']
        left, deps = split(old)
        right, updated = split(new)
        if left != right or not additions(deps, updated):
            return False
    return True

def product_paths(paths, base, head):
    manifests = MANIFESTS.intersection(paths)
    if not manifests:
        return paths
    def read(ref):
        return {p: json.loads(subprocess.check_output(['git', 'show', f'{ref}:{p}'], cwd=integrations.ROOT))
                for p in manifests}
    try:
        if tooling_change(read(base), read(head)):
            return [p for p in paths if p not in manifests]
    except (OSError, subprocess.CalledProcessError, ValueError):
        return paths
    return paths

def changed_paths(base, head):
    if not base or not head or set(base) == {'0'}:
        return None
    diff = subprocess.run(['git', 'diff', '--no-renames', '--name-only', '-z', base, head, '--'],
                          cwd=integrations.ROOT, stdout=subprocess.PIPE)
    if diff.returncode == 0:
        return product_paths([os.fsdecode(path) for path in diff.stdout.split(b'\0') if path], base, head)
    return None

def scope(paths, tests, event, ref, mode, skipped=None, native_inputs=None):
    jobs = classify(paths, tests) if paths is not None else ALL.copy()
    if ref == 'refs/heads/main' or event == 'workflow_dispatch' or mode == 'full':
        jobs.add('rust')
    metadata = None
    if 'rust' in jobs:
        try:
            metadata = integrations.workspace()
        except (OSError, subprocess.CalledProcessError, json.JSONDecodeError):
            return jobs | {'electron'}, 'full', dict.fromkeys(tests, 'Cargo metadata unavailable'), \
                electron.NativePlan('Cargo metadata unavailable')
    native = electron.select(paths, metadata, event, ref, mode, native_inputs)
    if native:
        jobs.add('electron')
    if 'rust' not in jobs:
        return jobs, 'full', {}, native

    narrow = event == 'pull_request' and ref != 'refs/heads/main' and mode in ('select', 'shadow')
    reason = None
    if not narrow:
        reason = 'full run: ' + (event if mode == 'select' else mode)
    elif paths is None:
        reason = 'diff unavailable'
    elif any(global_input(path) for path in paths):
        reason = 'shared build or CI configuration'
    selected, packages = integrations.select(tests, metadata, None if reason else paths, skipped)
    if reason:
        return jobs, 'full', dict.fromkeys(tests, reason), native
    plan = 'full' if mode == 'shadow' or not packages else json.dumps({
        'packages': sorted(packages), 'targets': sorted(selected),
    })
    return jobs, plan, selected, native

def summary_text(reason):
    return html.escape(reason).replace('|', '&#124;').replace('\n', ' ').replace('\r', ' ')

def native_summary(native, mode):
    label = 'Electron native integrations' + (' (shadow: running all)' if mode == 'shadow' else '')
    lines = [f'### {label}', '', '| Test | ' + ' | '.join(electron.LABELS[p] for p in electron.PLATFORMS) + ' |',
             '|---|' + '---|' * len(electron.PLATFORMS)]
    for name in sorted(electron.native_files()):
        cells = []
        for platform in electron.PLATFORMS:
            decision, reason = native.decision(platform, name)
            cells.append(f'{decision}: {summary_text(reason)}')
        lines.append(f'| `{name.removeprefix("desktop/")}` | {" | ".join(cells)} |')
    return lines + ['']

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('base')
    parser.add_argument('head')
    parser.add_argument('--pr', action='store_true', help='preview PR selection locally')
    parser.add_argument('--certificate', type=argparse.FileType('w', encoding='utf8'))
    args = parser.parse_args()
    tests = integrations.inventory()
    paths = changed_paths(args.base, args.head)
    mode = os.getenv('CI_INTEGRATIONS') or 'select'
    event = 'pull_request' if args.pr else os.getenv('GITHUB_EVENT_NAME', 'local')
    skipped = {}
    ref = os.getenv('GITHUB_REF')
    graph = classification.catalog(paths)
    jobs, plan, selected, native = scope(paths, tests, event, ref, mode, skipped, graph['native'])
    runtime = classification.runtime_files(graph)
    rows = electron.matrix(paths, native, mode, args.base, event, ref, runtime, graph['unitInput'])
    for row in rows:
        row['unit_files'] = graph['units'] if row['base'] else []
        files = runtime[row['platform']]
        if row['smoke'] and row['platform'] == 'linux' and (not files or row['native'] == 'full'
                or electron.QUOTA_INPUTS.intersection(paths or ())):
            quota = 'desktop/features/usage/verify/quota.runtime.mjs'
            if quota not in files:
                files.append(quota)
        row['runtime_files'] = files
    if args.certificate:
        cert = classification.Certificate(paths)
        cert.desktop(graph, rows)
        cert.backend(integrations.workspace(), tests, jobs, plan)
        json.dump(cert.export(), args.certificate)
        args.certificate.close()
    for job in sorted(ALL - {'electron'}):
        print(f'{job}={str(job in jobs).lower()}')
    print('desktop=' + json.dumps(rows))
    print('rust_plan=' + plan)
    if os.getenv('GITHUB_ACTIONS') == 'true':
        tree = subprocess.check_output(['git', 'ls-tree', '-rz', args.head], cwd=integrations.ROOT)
        keys = ci_reuse.fingerprints(tree, classify, tests, graph, rows, plan, 'rust' in jobs)
        print('inputs=' + json.dumps(keys))
    lines = []
    if rows:
        lines.extend(['### Desktop checks', '', '| Platform | Typecheck | Units | Bundle | Electron smoke |',
                      '|---|---|---|---|---|'])
        for row in rows:
            units = 'affected' if row['base'] else 'all' if row['units'] else 'skip'
            lines.append(f"| {row['platform']} | {row['typecheck']} | {units} | {row['bundle']} | {row['smoke']} |")
        lines.append('')
    if native and any(row['native'] != 'none' for row in rows):
        lines.extend(native_summary(native, mode))
    if 'rust' in jobs:
        label = 'Shadow (running all)' if mode == 'shadow' else 'Backend'
        packages = 'whole workspace' if plan == 'full' else ', '.join(json.loads(plan)['packages'])
        lines.extend([f'### Backend unit and binary tests: {packages}', ''])
        lines.extend([f'### {label} integrations: {len(selected)}/{len(tests)} targets selected', '',
                      '| Target | Decision | Reason |', '|---|---|---|'])
        for key in sorted(tests):
            decision = 'Run' if key in selected else 'Skip'
            reason = selected.get(key, 'No changed dependency or input')
            if key not in selected and key in skipped:
                reason = 'Reviewed as independent of ' + '; '.join(skipped[key])
            lines.append(f'| `{key}` | {decision} | {summary_text(reason)} |')
    if lines:
        if summary := os.getenv('GITHUB_STEP_SUMMARY'):
            with open(summary, 'a', encoding='utf-8', errors='replace') as file:
                print(*lines, sep='\n', file=file)
        else:
            print(*lines, sep='\n', file=sys.stderr)

if __name__ == '__main__':
    main()
