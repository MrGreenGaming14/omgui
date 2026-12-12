"""PR selection for desktop's Node-API integration tests, not its TypeScript suite."""
from dataclasses import dataclass, field
import json
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
NATIVE = ROOT / 'desktop/native'
ADDON = 'crates/omgui-app-node/src/'
JOURNALS = 'crates/omgui-bus/tests/fixtures/journal/'
CODEX = ('desktop/smoke-codex.mjs', 'desktop/image-smoke.mjs', 'desktop/chat-smoke-fixture.mjs')

# Whole files with no normally enabled Windows cases. The second usage test
# requires OMGUI_TEST_OMP, which neither Electron runner sets.
LINUX_ONLY = {'domain-screens.test.mjs', 'local-image.test.mjs', 'project-diff.test.mjs',
              'project-root.test.mjs', 'usage.test.mjs', 'voice.test.mjs'}
PLATFORMS = ('linux', 'windows')

# Only narrow reviewed leaf bindings and runtime inputs. Shared code (notably
# lib.rs, runtime, preferences and session handling) falls through to full.
INPUTS = {
    'test.mjs': (*CODEX, JOURNALS, ADDON + 'chrome.rs', ADDON + 'chrome/'),
    'domain-screens.test.mjs': (ADDON + 'domain_screens.rs',),
    'local-image.test.mjs': (*CODEX, ADDON + 'local_image.rs', ADDON + 'local_image_unix.rs'),
    'mermaid.test.mjs': (ADDON + 'mermaid.rs',),
    'notes.test.mjs': (),
    'preferences.test.mjs': (),
    'project-diff.test.mjs': ('desktop/host/projectDiff.ts', 'desktop/shared/projectDiff.ts',
                              ADDON + 'project_diff.rs', ADDON + 'project_files.rs', ADDON + 'project_files_linux.rs'),
    'project-files.test.mjs': (ADDON + 'project_files.rs', ADDON + 'project_files_linux.rs',
                               ADDON + 'project_files_windows.rs'),
    'project-root.test.mjs': CODEX,
    'session-activity.test.mjs': (
        'crates/omgui-harness/fixtures/omp/native/call_timing.jsonl',
        'crates/omgui-harness/fixtures/omp/native/18.22.2.jsonl',
        'crates/omgui-harness/fixtures/claude/native/11111111-2222-4333-8444-555555555555.jsonl',
        'crates/omgui-harness/fixtures/codex/rollout-basic.jsonl',
        'crates/omgui-harness/fixtures/opencode/native.json',
    ),
    'session-pins.test.mjs': (),
    'sidebar-projects.test.mjs': (JOURNALS,),
    'sidebar-sessions.test.mjs': (JOURNALS,),
    'theme.test.mjs': ('desktop/native/fixtures/Figtree-Regular.ttf', ADDON + 'theme.rs', 'crates/omgui-theme/src/'),
    'usage.test.mjs': (ADDON + 'usage.rs',),
    'voice.test.mjs': (ADDON + 'voice.rs',),
}


def registration_error():
    actual = {file.name for file in NATIVE.glob('*.test.mjs')}
    if (NATIVE / 'test.mjs').is_file():
        actual.add('test.mjs')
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
        if path == 'desktop/native/' + name or any(
                path == p or (p.endswith('/') and path.startswith(p)) for p in inputs):
            yield name


def required(path):
    return (path.startswith(('desktop/', 'crates/omgui-app-node/', 'crates/omgui-theme/', JOURNALS,
                             '.cargo/', '.github/actions/rust/', '.github/actions/sccache/'))
            or path in {'Cargo.toml', 'Cargo.lock', 'rust-toolchain', 'rust-toolchain.toml',
                        'scripts/ci-rust.py', 'scripts/sccache-stats.sh', 'scripts/ci_electron.py',
                        'scripts/ci_integrations.py', 'scripts/ci-scope.py', '.gitattributes',
                        'scripts/test_ci_integrations.py', '.github/workflows/release.yml', '.github/workflows/ci.yml'}
            or any(readers(path)))


def dependency_reason(paths, metadata):
    """Follow normal and build dependencies, including optional and non-host targets."""
    if not metadata:
        return 'Cargo metadata unavailable'
    root = Path(metadata['workspace_root'])
    packages = {Path(pkg['manifest_path']).parent: pkg for pkg in metadata['packages']}
    addon = root / 'crates/omgui-app-node'
    chains = {addon: 'omgui-app-node'}
    pending = [addon]
    while pending:
        directory = pending.pop()
        if directory not in packages:
            return f'Unmapped addon dependency: {directory}'
        for dep in packages[directory]['dependencies']:
            if dep['kind'] == 'dev' or not dep.get('path'):
                continue
            child = Path(dep['path'])
            if child not in chains:
                chains[child] = f"{dep['name']} → {chains[directory]}"
                pending.append(child)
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
        return ' '.join('native/' + name for name in sorted(self.selected[platform])) or 'none'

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
    backend = [p for p in paths if p.startswith('crates/') and not required(p)]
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
                if platform == 'windows' and path == ADDON + 'project_files_linux.rs':
                    continue
                if platform == 'linux' and (path in {ADDON + 'project_files_windows.rs', ADDON + 'chrome.rs'}
                                            or path.startswith(ADDON + 'chrome/')):
                    continue
                for name in matches:
                    if platform != 'windows' or name not in LINUX_ONLY:
                        tests.setdefault(name, path)
        elif (path.startswith(('desktop/renderer/', 'desktop/host/', 'desktop/shared/', 'desktop/assets/'))
              or path in {'desktop/smoke.mjs', 'desktop/build.mjs', 'desktop/dev.mjs'}
              or (path.startswith('desktop/') and path.count('/') == 1 and path.endswith('-smoke.mjs'))):
            continue
        elif required(path):
            return NativePlan(f'Shared or unclassified input: {path}')
    return plan


if __name__ == '__main__':
    if error := registration_error():
        raise SystemExit(error)
    print(json.dumps(INPUTS))
