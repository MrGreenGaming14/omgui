#!/usr/bin/env python3
"""Emit CI job flags for changed paths. Git input is NUL-delimited, including both sides of moves."""
import argparse
import html
import json
import os
import subprocess
import sys

import ci_electron as electron
import ci_integrations as integrations

ALL = {'rust', 'go', 'electron', 'theme'}
FULL_RUST = {
    '.github/workflows/ci.yml', '.github/workflows/ci-platform.yml', '.github/workflows/release.yml',
    '.gitattributes', 'Cargo.toml', 'Cargo.lock', 'rust-toolchain', 'rust-toolchain.toml',
    'scripts/ci-scope.py', 'scripts/ci-rust.py', 'scripts/ci_integrations.py', 'scripts/ci_electron.py',
    'scripts/integration-tests.json', 'scripts/test_ci_integrations.py', 'scripts/sccache-stats.sh',
    'scripts/integration-behaviors.json',
    'go.work', 'go.work.sum',
}


def global_input(path):
    return path in FULL_RUST or path.startswith(('.cargo/', '.config/', '.github/actions/rust/', '.github/actions/sccache/'))


def classify(paths, tests):
    jobs = set()
    for path in paths:
        if path in {'.github/workflows/ci.yml', 'scripts/ci-scope.py', '.gitattributes'}:
            return ALL
        if path == '.github/workflows/ci-platform.yml':
            jobs.update(('go', 'rust'))
        if path.startswith('netd/') or path in {'go.work', 'go.work.sum'}:
            jobs.add('go')
        if electron.required(path):
            jobs.add('electron')
        if (path.startswith(('crates/', 'experiments/astryx-workspace/')) or global_input(path)
                or any(integrations.readers(tests, path))):
            jobs.add('rust')
        if path in {'package.json', 'package-lock.json', 'scripts/astryx-tokens.mjs', 'crates/omgui-theme/src/astryx.rs'}:
            jobs.add('theme')
    return jobs


def changed_paths(base, head):
    if not base or not head or set(base) == {'0'}:
        return None
    diff = subprocess.run(['git', 'diff', '--no-renames', '--name-only', '-z', base, head, '--'], stdout=subprocess.PIPE)
    if diff.returncode == 0:
        return [os.fsdecode(path) for path in diff.stdout.split(b'\0') if path]
    return None


def scope(paths, tests, event, ref, mode, skipped=None):
    jobs = classify(paths, tests) if paths is not None else ALL.copy()
    if ref == 'refs/heads/main' or event == 'workflow_dispatch' or mode == 'full':
        jobs.update(('rust', 'electron'))
    if 'rust' not in jobs:
        return jobs, 'full', {}

    narrow = event == 'pull_request' and ref != 'refs/heads/main' and mode in ('select', 'shadow')
    reason = None
    if not narrow:
        reason = 'full run: ' + (event if mode == 'select' else mode)
    elif paths is None:
        reason = 'diff unavailable'
    elif any(global_input(path) for path in paths):
        reason = 'shared build or CI configuration'
    try:
        metadata = integrations.workspace()
    except (OSError, subprocess.CalledProcessError, json.JSONDecodeError):
        # The compile step independently checks the full nextest binary list.
        return jobs, 'full', dict.fromkeys(tests, 'Cargo metadata unavailable')
    selected = integrations.select(tests, metadata, None if reason else paths, skipped)
    if reason:
        return jobs, 'full', dict.fromkeys(tests, reason)
    plan = 'full' if mode == 'shadow' or len(selected) == len(tests) else json.dumps(sorted(selected))
    return jobs, plan, selected


def native_plan(paths, event, ref, mode):
    if event != 'pull_request' or ref == 'refs/heads/main' or mode not in ('select', 'shadow'):
        return 'full', 'full'
    selected = electron.select(paths)
    return ('full' if mode == 'shadow' else selected), selected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('base')
    parser.add_argument('head')
    parser.add_argument('--pr', action='store_true', help='preview PR selection locally')
    args = parser.parse_args()
    tests = integrations.inventory()
    paths = changed_paths(args.base, args.head)
    mode = os.getenv('CI_INTEGRATIONS') or 'select'
    event = 'pull_request' if args.pr else os.getenv('GITHUB_EVENT_NAME', 'local')
    skipped = {}
    ref = os.getenv('GITHUB_REF')
    jobs, plan, selected = scope(paths, tests, event, ref, mode, skipped)
    for job in sorted(ALL):
        print(f'{job}={str(job in jobs).lower()}')
    print('integrations=' + plan)
    lines = []
    if 'electron' in jobs:
        native, preview = native_plan(paths, event, ref, mode)
        print('native=' + native)
        lines.extend([f'### Electron native integrations: {native}', ''])
        if preview != native:
            lines.extend([f'Shadow selection: {preview}', ''])
    if 'rust' in jobs:
        label = 'Shadow (running all)' if mode == 'shadow' else 'Backend'
        lines.extend([f'### {label} integrations: {len(selected)}/{len(tests)} targets selected', '',
                      '| Target | Decision | Reason |', '|---|---|---|'])
        for key in sorted(tests):
            decision = 'Run' if key in selected else 'Skip'
            reason = selected.get(key, 'No changed dependency or input')
            if key not in selected and key in skipped:
                reason = 'Reviewed as independent of ' + '; '.join(skipped[key])
            text = html.escape(reason).replace('|', '&#124;').replace('\n', ' ').replace('\r', ' ')
            lines.append(f'| `{key}` | {decision} | {text} |')
    if lines:
        if summary := os.getenv('GITHUB_STEP_SUMMARY'):
            with open(summary, 'a', encoding='utf-8', errors='replace') as file:
                print(*lines, sep='\n', file=file)
        else:
            print(*lines, sep='\n', file=sys.stderr)


if __name__ == '__main__':
    main()
