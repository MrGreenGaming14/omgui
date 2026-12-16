"""Select desktop checks and their build prerequisites independently per runner."""
from dataclasses import dataclass, field
import json
from pathlib import Path
import sys

from ci_integrations import ADDON_DIR, ROOT, build_dependencies, rust_input

ADDON = ADDON_DIR + '/src/'
ADDON_TEST = ADDON_DIR + '/test.mjs'
FILES = 'crates/omgui-project-files/src/'
MACOS_ONLY = {FILES + 'macos.rs', FILES + 'helper.rs', FILES + 'sandbox.rs', FILES + 'bin/omgui-files.rs'}
JOURNALS = 'crates/omgui-bus/tests/fixtures/journal/'
CODEX = ('tooling/driver/fixtures/codex.mjs', 'desktop/features/images/verify/image.mjs',
         'tooling/driver/fixtures/chat.mjs')

LINUX_ONLY = set(json.loads(Path(__file__).with_name('linux-native.json').read_text(encoding='utf-8')))
PLATFORMS = ('linux', 'windows')

INPUTS = {
    ADDON_TEST: (*CODEX, JOURNALS, ADDON + 'chrome.rs', ADDON + 'chrome/'),
    'desktop/features/domain-screens/native/domain-screens.test.mjs': (ADDON + 'domain_screens.rs',),
    'desktop/features/images/native/local-image.test.mjs': (*CODEX, ADDON + 'local_image.rs', ADDON + 'local_image_unix.rs'),
    'desktop/features/mermaid/native/mermaid.test.mjs': (ADDON + 'mermaid.rs',),
    'desktop/features/notes/native/notes.test.mjs': (),
    'desktop/features/preferences/native/preferences.test.mjs': (),
    'desktop/features/diff/native/project-diff.test.mjs': (
        'desktop/features/diff/host/projectDiff.ts', 'desktop/features/diff/shared/projectDiff.ts',
        ADDON + 'project_diff.rs', FILES + 'lib.rs', FILES + 'linux.rs', FILES + 'windows.rs',
    ),
    'desktop/features/files/native/project-files.test.mjs': (ADDON + 'project_files.rs', FILES),
    'desktop/features/projects/native/project-root.test.mjs': CODEX,
    'desktop/features/session-activity/native/session-activity.test.mjs': (
        'crates/omgui-harness/fixtures/omp/native/call_timing.jsonl',
        'crates/omgui-harness/fixtures/omp/native/18.22.2.jsonl',
        'crates/omgui-harness/fixtures/claude/native/11111111-2222-4333-8444-555555555555.jsonl',
        'crates/omgui-harness/fixtures/codex/rollout-basic.jsonl',
        'crates/omgui-harness/fixtures/opencode/native.json',
    ),
    'desktop/features/sessions/native/session-pins.test.mjs': (),
    'desktop/features/projects/native/sidebar-projects.test.mjs': (JOURNALS,),
    'desktop/features/sessions/native/sidebar-sessions.test.mjs': (JOURNALS,),
    'desktop/features/theme/native/theme.test.mjs': (
        'desktop/features/theme/native/fixtures/Figtree-Regular.ttf', ADDON + 'theme.rs', 'crates/omgui-theme/src/',
    ),
    'desktop/features/usage/native/usage.test.mjs': (ADDON + 'usage.rs',),
    'desktop/features/voice/native/voice.test.mjs': (ADDON + 'voice.rs',),
}

def registration_error():
    actual = {file.relative_to(ROOT).as_posix()
              for file in ROOT.glob('desktop/features/*/native/*.test.mjs') if file.is_file()}
    if (ROOT / ADDON_TEST).is_file():
        actual.add(ADDON_TEST)
    if missing := actual ^ INPUTS.keys():
        return f'Native test registration mismatch: {sorted(missing)}'
    if unknown := LINUX_ONLY - actual:
        return f'Unknown Linux-only tests: {sorted(unknown)}'
    for name, inputs in INPUTS.items():
        for path in inputs:
            source = ROOT / path
            if (not source.is_relative_to(ROOT) or '..' in source.parts
                    or source.relative_to(ROOT).as_posix() != path.removesuffix('/')
                    or not (source.is_dir() if path.endswith('/') else source.is_file())):
                return f'{name}: invalid native input {path!r}'

def readers(path):
    for name, inputs in INPUTS.items():
        if path == name or any(
                path == p or (p.endswith('/') and path.startswith(p)) for p in inputs):
            yield name

def required(path):
    return (path.startswith(('desktop/', '.cargo/', '.github/actions/rust/', '.github/actions/sccache/'))
            or path in {'Cargo.toml', 'Cargo.lock', 'rust-toolchain', 'rust-toolchain.toml',
                        '.github/ci/ci-rust.py', '.github/ci/sccache-stats.sh', '.github/ci/linux-native.json',
                        '.gitattributes', '.github/workflows/release.yml', '.github/workflows/ci.yml'}
            or any(readers(path)))

def ui_only(path):
    if (path.startswith(('desktop/app/', 'desktop/ui/', 'desktop/assets/'))
            or path in {'desktop/build/build.mjs', 'desktop/build/dev.mjs', 'desktop/tsconfig.json',
                        'desktop/build/check-native-inputs.mjs'}):
        return True
    parts = path.split('/')
    return (len(parts) >= 5 and parts[:2] == ['desktop', 'features']
            and parts[3] in {'renderer', 'host', 'shared', 'verify'})

def dependency_reason(paths, metadata):
    """Follow normal and build dependencies, including optional and non-host targets."""
    if not metadata:
        return 'Cargo metadata unavailable'
    root = Path(metadata['workspace_root'])
    packages = {Path(pkg['manifest_path']).parent: pkg for pkg in metadata['packages']}
    addon = root / ADDON_DIR
    try:
        chains = build_dependencies(packages, addon)
    except KeyError as missing:
        return f'Unmapped addon dependency: {missing.args[0]}'
    for path in paths:
        source = root / path
        owner = next((p for p in source.parents if p in packages), None)
        if owner is None:
            return f'Unowned Cargo input: {path}'
        if owner in chains and source.relative_to(owner).parts[0] not in ('tests', 'fixtures'):
            return f'{path}: {chains[owner]}'

@dataclass
class NativePlan:
    full: str = ''
    selected: dict = field(default_factory=lambda: {os: {} for os in PLATFORMS})

    def command(self, platform, mode):
        if self.full or mode == 'shadow':
            return 'full'
        return ' '.join(path.removeprefix('desktop/') for path in sorted(self.selected[platform])) or 'none'

    def decision(self, platform, name):
        if self.full:
            return 'Run', self.full
        if reason := self.selected[platform].get(name):
            return 'Run', reason
        if platform == 'windows' and name in LINUX_ONLY:
            return 'Skip', 'No enabled Windows cases'
        if any(name in tests for tests in self.selected.values()):
            return 'Skip', 'Changed binding is for the other platform'
        return 'Skip', 'No changed dependency or input'

def binding_supported(path, platform):
    if path in MACOS_ONLY:
        return False
    if platform == 'windows':
        return path != FILES + 'linux.rs'
    return path not in {FILES + 'windows.rs', ADDON + 'chrome.rs'} and not path.startswith(ADDON + 'chrome/')

def select(paths, metadata, event, ref, mode):
    """A missing plan means no native inputs; an empty plan needs no native tests."""
    if paths is None:
        return NativePlan('Diff unavailable')
    if ref == 'refs/heads/main':
        return NativePlan('Full run: main')
    if event == 'workflow_dispatch' or mode == 'full':
        return NativePlan('Full run: ' + ('manual dispatch' if event == 'workflow_dispatch' else 'CI_INTEGRATIONS=full'))
    backend = [p for p in paths if rust_input(p) and not required(p)]
    if backend and (reason := dependency_reason(backend, metadata)):
        return NativePlan(reason)
    if not any(required(p) for p in paths):
        return None
    if event not in ('pull_request', 'push') or mode not in ('select', 'shadow'):
        return NativePlan(f'Full run: {event} ({mode})')
    if error := registration_error():
        return NativePlan(error)
    plan = NativePlan()
    for path in paths:
        if matches := list(readers(path)):
            for platform, tests in plan.selected.items():
                if not binding_supported(path, platform):
                    continue
                for name in matches:
                    if platform != 'windows' or name not in LINUX_ONLY:
                        tests.setdefault(name, path)
        elif ui_only(path):
            continue
        elif required(path):
            return NativePlan(f'Shared or unclassified input: {path}')
    return plan

QUOTA_INPUTS = {
    'desktop/features/usage/verify/quota.runtime.mjs', ADDON + 'usage.rs',
    'tooling/driver/run.mjs', 'tooling/driver/isolation.mjs', 'tooling/driver/window.mjs',
    'tooling/driver/ui.mjs', 'tooling/driver/fixtures/journal.mjs', 'tooling/driver/fixtures/seed.mjs', *CODEX,
}

def matrix(paths, native, mode, base, event='pull_request', ref='', runtime=None):
    full = (paths is None or mode in ('shadow', 'full') or ref == 'refs/heads/main'
            or event == 'workflow_dispatch' or bool({'.github/workflows/ci.yml', '.gitattributes'}.intersection(paths)))
    if event != 'pull_request' or mode != 'select' or full:
        base = ''
    units = check = bundle = quota = False
    for path in paths or ():
        if path in QUOTA_INPUTS:
            quota = True
        if not path.startswith('desktop/') or path.startswith('desktop/addon/'):
            continue
        parts = path.split('/')
        if len(parts) >= 5 and parts[1] == 'features' and parts[3] in ('native', 'verify'):
            continue
        if path == 'desktop/build/check-native-inputs.mjs':
            continue
        if path == 'desktop/tsconfig.json':
            check = units = True
            base = ''
        elif ui_only(path):
            if path.endswith(('.ts', '.tsx')):
                check = units = True
            if not path.endswith(('.test.ts', '.test.tsx')):
                bundle = True
        else:
            units = check = bundle = True
            base = ''
    selections = [native.command(platform, mode) if native else 'none' for platform in PLATFORMS]
    return schedule(full, units, check, bundle, quota, base, *selections,
                    *(bool(runtime and runtime[p]) for p in PLATFORMS))

def schedule(full, units, check, bundle, quota, base, linux_tests, windows_tests, linux_runtime, windows_runtime):
    rows = []
    for platform, os, tests, runtime in [('linux', 'ubuntu-24.04', linux_tests, linux_runtime),
                                         ('windows', 'windows-latest', windows_tests, windows_runtime)]:
        if full:
            tests = 'full'
        linux = platform == 'linux'
        smoke = runtime or (linux and (quota or tests == 'full'))
        build = full or smoke or (bundle and linux)
        typecheck = full or (check and linux)
        if full or units or typecheck or build or tests != 'none':
            addon = smoke or tests != 'none'
            rows.append(dict(os=os, platform=platform, native=tests, smoke=smoke, bundle=build,
                             addon=addon, check_addon=addon and not any(row['addon'] for row in rows),
                             typecheck=typecheck, units=full or units, base=base if units and not full else ''))
    return rows

def check_coverage(lines):
    seen = set()
    for line in lines:
        inputs, expected = json.loads(line)
        actual = schedule(*inputs)
        if actual != expected:
            raise ValueError(f'Desktop coverage mismatch for {inputs}: expected {expected}, got {actual}')
        seen.add(tuple(inputs))
    if len(seen) != 2**8 * 3**2:
        raise ValueError(f'Incomplete Lean coverage table: {len(seen)} cases')
    print(f'Checked {len(seen)} desktop matrix cases against the Lean scheduler.')

if __name__ == '__main__':
    if sys.argv[1:] == ['--check-coverage']:
        check_coverage(sys.stdin)
    else:
        if error := registration_error():
            raise SystemExit(error)
        print(json.dumps(INPUTS))
