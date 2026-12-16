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
CODEX = ('tooling/driver/fixtures/codex.mjs', 'desktop/features/images/verify/image.mjs',
         'tooling/driver/fixtures/chat.mjs')

PLATFORMS = ('linux', 'windows', 'macos')
RUNNERS = {'linux': 'ubuntu-24.04', 'windows': 'windows-latest', 'macos': 'macos-latest'}
NODE_PLATFORMS = {'linux': 'linux', 'windows': 'win32', 'macos': 'darwin'}
LABELS = {'linux': 'Linux', 'windows': 'Windows', 'macos': 'macOS'}
POLICY = json.loads(Path(__file__).with_name('native-exclusions.json').read_text(encoding='utf-8'))
EXCLUDED = {platform: set(POLICY.get(NODE_PLATFORMS[platform], ())) for platform in PLATFORMS}

INPUTS = {
    ADDON_TEST: (ADDON + 'chrome.rs', ADDON + 'chrome/'),
    'desktop/features/domain-screens/native/domain-screens.test.mjs': (ADDON + 'domain_screens.rs',),
    'desktop/features/images/native/local-image.test.mjs': (ADDON + 'local_image.rs', ADDON + 'local_image_unix.rs'),
    'desktop/features/mermaid/native/mermaid.test.mjs': (ADDON + 'mermaid.rs',),
    'desktop/features/notes/native/notes.test.mjs': (),
    'desktop/features/preferences/native/preferences.test.mjs': (),
    'desktop/features/diff/native/project-diff.test.mjs': (
        ADDON + 'project_diff.rs', FILES + 'lib.rs', FILES + 'linux.rs', FILES + 'windows.rs',
    ),
    'desktop/features/files/native/project-files.test.mjs': (ADDON + 'project_files.rs', FILES),
    'desktop/features/projects/native/project-root.test.mjs': (),
    'desktop/features/session-activity/native/session-activity.test.mjs': (),
    'desktop/features/sessions/native/session-pins.test.mjs': (),
    'desktop/features/projects/native/sidebar-projects.test.mjs': (),
    'desktop/features/sessions/native/sidebar-sessions.test.mjs': (),
    'desktop/features/theme/native/theme.test.mjs': (ADDON + 'theme.rs', 'crates/omgui-theme/src/'),
    'desktop/features/usage/native/usage.test.mjs': (ADDON + 'usage.rs',),
    'desktop/features/voice/native/voice.test.mjs': (ADDON + 'voice.rs',),
}

def native_files():
    actual = {file.relative_to(ROOT).as_posix()
              for file in ROOT.glob('desktop/features/*/native/*.test.mjs') if file.is_file()}
    if (ROOT / ADDON_TEST).is_file():
        actual.add(ADDON_TEST)
    return actual

def registration_error(actual):
    if missing := INPUTS.keys() - actual:
        return f'Unknown native tests in binding inputs: {sorted(missing)}'
    if unknown := POLICY.keys() - NODE_PLATFORMS.values():
        return f'Unknown native exclusion platforms: {sorted(unknown)}'
    if unknown := set().union(*EXCLUDED.values()) - actual:
        return f'Unknown excluded native tests: {sorted(unknown)}'
    for name, inputs in INPUTS.items():
        for path in inputs:
            source = ROOT / path
            if (not source.is_relative_to(ROOT) or '..' in source.parts
                    or source.relative_to(ROOT).as_posix() != path.removesuffix('/')
                    or not (source.is_dir() if path.endswith('/') else source.is_file())):
                return f'{name}: invalid native input {path!r}'

def readers(path):
    for name, inputs in INPUTS.items():
        if any(path == p or (p.endswith('/') and path.startswith(p)) for p in inputs):
            yield name

def required(path):
    return (path.startswith(('desktop/', '.cargo/', '.github/actions/rust/', '.github/actions/sccache/'))
            or path in {'Cargo.toml', 'Cargo.lock', 'rust-toolchain', 'rust-toolchain.toml',
                        '.github/ci/ci-rust.py', '.github/ci/sccache-stats.sh', '.github/ci/native-exclusions.json',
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
        if name in EXCLUDED[platform]:
            return 'Skip', f'No enabled {LABELS[platform]} cases'
        if self.full:
            return 'Run', self.full
        if reason := self.selected[platform].get(name):
            return 'Run', reason
        if any(name in tests for tests in self.selected.values()):
            return 'Skip', 'Changed binding is for another platform'
        return 'Skip', 'No changed dependency or input'

def binding_supported(path, platform):
    if path in MACOS_ONLY:
        return platform == 'macos'
    if platform == 'windows':
        return path != FILES + 'linux.rs'
    if platform == 'macos' and path == FILES + 'linux.rs':
        return False
    return path not in {FILES + 'windows.rs', ADDON + 'chrome.rs'} and not path.startswith(ADDON + 'chrome/')

def select(paths, metadata, event, ref, mode, native_inputs=None):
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
    if not any((native_inputs and p in native_inputs) or required(p) for p in paths):
        return None
    if event not in ('pull_request', 'push') or mode not in ('select', 'shadow'):
        return NativePlan(f'Full run: {event} ({mode})')
    actual = native_files()
    if error := registration_error(actual):
        return NativePlan(error)
    unreviewed = actual - INPUTS.keys()
    plan = NativePlan()
    for path in paths:
        reviewed = set(readers(path))
        matches = set(native_inputs.get(path, ())) if native_inputs else set()
        if path in actual:
            matches.add(path)
        if reviewed:
            matches.update(reviewed | unreviewed)
        if matches:
            for platform, tests in plan.selected.items():
                if not binding_supported(path, platform):
                    continue
                for name in matches:
                    if name not in EXCLUDED[platform]:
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

def matrix(paths, native, mode, base, event='pull_request', ref='', runtime=None, unit_input=False):
    full = (paths is None or mode in ('shadow', 'full') or ref == 'refs/heads/main'
            or event == 'workflow_dispatch' or bool({'.github/workflows/ci.yml', '.gitattributes'}.intersection(paths)))
    if event != 'pull_request' or mode != 'select' or full:
        base = ''
    units = unit_input
    check = bundle = quota = False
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

def schedule(full, units, check, bundle, quota, base, linux_tests, windows_tests, macos_tests,
             linux_runtime, windows_runtime, macos_runtime):
    rows = []
    for platform, tests, runtime in [('linux', linux_tests, linux_runtime),
                                     ('windows', windows_tests, windows_runtime),
                                     ('macos', macos_tests, macos_runtime)]:
        os = RUNNERS[platform]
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
    if len(seen) != 2**9 * 3**3:
        raise ValueError(f'Incomplete Lean coverage table: {len(seen)} cases')
    print(f'Checked {len(seen)} desktop matrix cases against the Lean scheduler.')

if __name__ == '__main__':
    if sys.argv[1:] == ['--check-coverage']:
        check_coverage(sys.stdin)
    else:
        from ci_classification import catalog
        actual = native_files()
        if error := registration_error(actual):
            raise SystemExit(error)
        graph = catalog(None)
        print(json.dumps({'tests': sorted(actual), 'edges': graph['edges']}))
