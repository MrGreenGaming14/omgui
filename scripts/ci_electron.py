"""PR selection for desktop's Node-API integration tests, not its TypeScript suite."""
from pathlib import Path


NATIVE = Path(__file__).resolve().parents[1] / 'desktop/native'
ADDON = 'crates/omgui-app-node/src/'
JOURNALS = 'crates/omgui-bus/tests/fixtures/journal/'
CODEX = ('desktop/smoke-codex.mjs', 'desktop/image-smoke.mjs')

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
    'session-pins.test.mjs': (),
    'sidebar-projects.test.mjs': (JOURNALS,),
    'sidebar-sessions.test.mjs': (JOURNALS,),
    'theme.test.mjs': ('desktop/native/fixtures/Figtree-Regular.ttf', ADDON + 'theme.rs', 'crates/omgui-theme/src/'),
    'usage.test.mjs': (ADDON + 'usage.rs',),
    'voice.test.mjs': (ADDON + 'voice.rs',),
}


def required(path):
    return (path.startswith(('desktop/', 'crates/omgui-app-node/', 'crates/omgui-theme/', JOURNALS,
                             '.cargo/', '.github/actions/rust/', '.github/actions/sccache/'))
            or path in {'Cargo.toml', 'Cargo.lock', 'rust-toolchain', 'rust-toolchain.toml',
                        'scripts/ci-rust.py', 'scripts/sccache-stats.sh', 'scripts/ci_electron.py',
                        'scripts/test_ci_integrations.py', '.github/workflows/release.yml'})


def select(paths):
    """Return only fixed runner arguments, never filenames supplied by the diff."""
    if paths is None:
        return 'full'
    # Don't assume a new test is independent of previously reviewed inputs.
    actual = {file.name for file in NATIVE.glob('*.test.mjs')}
    if not (NATIVE / 'test.mjs').is_file() or actual | {'test.mjs'} != INPUTS.keys():
        return 'full'
    selected = set()
    for path in paths:
        readers = {name for name, inputs in INPUTS.items()
                   if path == 'desktop/native/' + name or any(
                       path == p or (p.endswith('/') and path.startswith(p)) for p in inputs)}
        if readers:
            selected.update(readers)
        # UI smoke scripts aren't part of test:native. Match their shared
        # Codex/image fixtures above before treating them as UI-only.
        elif (path.startswith(('desktop/renderer/', 'desktop/host/', 'desktop/shared/', 'desktop/assets/'))
              or path in {'desktop/smoke.mjs', 'desktop/build.mjs', 'desktop/dev.mjs'}
              or (path.startswith('desktop/') and path.count('/') == 1 and path.endswith('-smoke.mjs'))):
            continue
        elif required(path) or path.startswith('crates/') or path in {
                '.github/workflows/ci.yml', '.gitattributes', 'scripts/ci-scope.py'}:
            return 'full'
    return ' '.join('native/' + name for name in sorted(selected)) or 'none'
