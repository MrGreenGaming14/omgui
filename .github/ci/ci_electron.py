"""PR selection for desktop's Node-API integration tests, not its TypeScript suite."""
from dataclasses import dataclass, field
import json
from pathlib import Path

from ci_integrations import ADDON_DIR, ROOT, RUST_PREFIXES, build_dependencies

ADDON = ADDON_DIR + '/src/'
ADDON_TEST = ADDON_DIR + '/test.mjs'
FILES = 'crates/omgui-project-files/src/'
MACOS_ONLY = {FILES + 'macos.rs', FILES + 'helper.rs', FILES + 'sandbox.rs', FILES + 'bin/omgui-files.rs'}
JOURNALS = 'crates/omgui-bus/tests/fixtures/journal/'
CODEX = ('desktop/smoke/smoke-codex.mjs', 'desktop/features/images/smoke/image-smoke.mjs',
         'desktop/smoke/chat-smoke-fixture.mjs')

LINUX_ONLY = {
    'desktop/features/domain-screens/native/domain-screens.test.mjs',
    'desktop/features/images/native/local-image.test.mjs',
    'desktop/features/projects/native/project-root.test.mjs',
    'desktop/features/usage/native/usage.test.mjs',
    'desktop/features/voice/native/voice.test.mjs',
}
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
    return (path.startswith(('desktop/', 'crates/omgui-theme/', JOURNALS,
                             '.cargo/', '.github/actions/rust/', '.github/actions/sccache/'))
            or path in {'Cargo.toml', 'Cargo.lock', 'rust-toolchain', 'rust-toolchain.toml',
                        '.github/ci/ci-rust.py', '.github/ci/sccache-stats.sh', '.github/ci/ci_electron.py',
                        '.github/ci/ci_integrations.py', '.github/ci/ci-scope.py', '.gitattributes',
                        '.github/ci/test_ci_integrations.py', '.github/workflows/release.yml', '.github/workflows/ci.yml'}
            or any(readers(path)))

def ui_only(path):
    if (path.startswith(('desktop/app/', 'desktop/ui/', 'desktop/assets/'))
            or path in {'desktop/smoke/smoke.mjs', 'desktop/build/build.mjs', 'desktop/build/dev.mjs'}):
        return True
    parts = path.split('/')
    return (len(parts) >= 5 and parts[:2] == ['desktop', 'features']
            and (parts[3] in {'renderer', 'host', 'shared'}
                 or (parts[3] == 'smoke' and len(parts) == 5 and path.endswith('.mjs'))))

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

def select(paths, metadata, event, ref, mode):
    """A missing plan means no Electron job; an empty plan means UI checks only."""
    if paths is None:
        return NativePlan('Diff unavailable')
    if ref == 'refs/heads/main':
        return NativePlan('Full run: main')
    if event == 'workflow_dispatch' or mode == 'full':
        return NativePlan('Full run: ' + ('manual dispatch' if event == 'workflow_dispatch' else 'CI_INTEGRATIONS=full'))
    backend = [p for p in paths if p.startswith(RUST_PREFIXES) and not required(p)]
    if backend and (reason := dependency_reason(backend, metadata)):
        return NativePlan(reason)
    if not any(required(p) for p in paths):
        return None
    if event != 'pull_request' or mode not in ('select', 'shadow'):
        return NativePlan(f'Full run: {event} ({mode})')
    if error := registration_error():
        return NativePlan(error)
    plan = NativePlan()
    for path in paths:
        if matches := list(readers(path)):
            for platform, tests in plan.selected.items():
                if platform == 'windows' and path == FILES + 'linux.rs':
                    continue
                if platform == 'linux' and (path in {FILES + 'windows.rs', ADDON + 'chrome.rs'}
                                            or path.startswith(ADDON + 'chrome/')):
                    continue
                if path in MACOS_ONLY:
                    continue
                for name in matches:
                    if platform != 'windows' or name not in LINUX_ONLY:
                        tests.setdefault(name, path)
        elif ui_only(path):
            continue
        elif required(path):
            return NativePlan(f'Shared or unclassified input: {path}')
    return plan

if __name__ == '__main__':
    if error := registration_error():
        raise SystemExit(error)
    print(json.dumps(INPUTS))
