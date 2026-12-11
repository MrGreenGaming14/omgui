#!/usr/bin/env python3
"""Emit CI job flags for changed paths. Git input is NUL-delimited, including both sides of moves."""
import os
import subprocess
import sys

ALL = {'rust', 'go', 'electron', 'theme'}


def classify(paths):
    jobs = set()
    for path in paths:
        if path in {'.github/workflows/ci.yml', 'scripts/ci-scope.py', '.gitattributes'}:
            return ALL
        if path == '.github/workflows/ci-platform.yml':
            jobs.update(('go', 'rust'))
        if path.startswith('netd/') or path in {'go.work', 'go.work.sum'}:
            jobs.add('go')
        if path.startswith('desktop/'):
            jobs.add('electron')
        if path.startswith(('crates/', '.cargo/')) or path in {'Cargo.toml', 'Cargo.lock', '.config/hakari.toml', 'rust-toolchain', 'rust-toolchain.toml', 'scripts/lint-ui-literals.sh', 'scripts/test_ci_rust.py'}:
            jobs.add('rust')
        if path in {'Cargo.toml', 'Cargo.lock', 'rust-toolchain', 'rust-toolchain.toml', 'scripts/ci-rust.py', 'scripts/sccache-stats.sh'} or path.startswith(('.cargo/', '.github/actions/rust/', '.github/actions/sccache/')):
            jobs.update(('rust', 'electron'))
        if path.startswith(('crates/omgui-app-node/', 'crates/omgui-button-script/', 'crates/omgui-bus/tests/fixtures/journal/', 'crates/omgui-ui-kit/fonts/')):
            jobs.add('electron')
        if path in {'package.json', 'package-lock.json', 'scripts/astryx-tokens.mjs', 'crates/omgui-theme/src/astryx.rs'}:
            jobs.add('theme')
    return jobs


def main():
    base, head = sys.argv[1:]
    # A new branch, manual dispatch or unavailable comparison must never silently skip CI.
    jobs = ALL
    if base and head and set(base) != {'0'}:
        diff = subprocess.run(['git', 'diff', '--no-renames', '--name-only', '-z', base, head, '--'], stdout=subprocess.PIPE)
        if diff.returncode == 0:
            jobs = classify(os.fsdecode(path) for path in diff.stdout.split(b'\0') if path)
    for job in sorted(ALL):
        print(f'{job}={str(job in jobs).lower()}')


if __name__ == '__main__':
    main()
