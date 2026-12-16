import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile

import ci_integrations as integrations
import ci_reuse

ROOT = integrations.ROOT
ARCHIVE = 'backend.tar.zst'
PLAN = 'backend-plan.json'
NEXTEST_ZIP = 'backend-nextest.zip'
NEXTEST_BIN = 'cargo-nextest.exe' if os.name == 'nt' else 'cargo-nextest'
OMP_RELEASE = 'https://github.com/can1357/oh-my-pi/releases/download/v19.0.0'
OMP_ASSETS = {
    ('Windows', 'AMD64'): ('omp-windows-x64.exe', '36ac685c7b932f4bb81ccc5a7116abee90575d32110e74dd2a066e082690d941'),
    ('Linux', 'x86_64'): ('omp-linux-x64', 'c7cc5c8d505053c8ffaf180417e5d5c781235b9d936f286810560151120109bf'),
    ('Darwin', 'arm64'): ('omp-darwin-arm64', 'a5ee90b2ffcc0c1f031dbd4bedd4ff8e0c884ec8e69b700f4c5d76a1eae89daf'),
}


def omp_asset(system, machine):
    if asset := OMP_ASSETS.get((system, machine)):
        return asset
    raise ValueError(f'No pinned OMP binary for {system} {machine}')


def runtime_paths(requirements):
    suffix = '.exe' if os.name == 'nt' else ''
    paths = {}
    if requirements['stub']:
        paths['OMGUI_SANDBOX_STUB'] = ROOT / 'target' / 'ci' / f'omgui-sandbox-stub{suffix}'
    if requirements['netd']:
        paths['OMGUI_NETD'] = ROOT / 'target' / 'backend-runtime' / f'omgui-netd{suffix}'
    return paths


def cache_key(build, targets, requirements, full, pr):
    flags = {key: value for key, value in os.environ.items()
             if key.startswith(('CARGO_BUILD_', 'CARGO_PROFILE_', 'CARGO_TARGET_', 'CARGO_ENCODED_',
                                'CMAKE_', 'GO', 'CGO_'))
             or key in {'RUSTFLAGS', 'RUSTC', 'CARGO_HOME', 'CARGO_INCREMENTAL', 'CC', 'CXX', 'CFLAGS', 'CXXFLAGS', 'LDFLAGS'}}
    compiler = (subprocess.check_output(('rustc', '-vV'), text=True),
                subprocess.check_output(('cargo', '-V'), text=True))
    platform = [os.environ[key] for key in ('RUNNER_OS', 'RUNNER_ARCH', 'ImageOS', 'ImageVersion')]
    digest = hashlib.sha256(os.environ['RUST_INPUTS'].encode())
    digest.update(json.dumps([str(ROOT), platform, compiler, build, sorted(targets), full, requirements, flags],
                             sort_keys=True).encode())
    return f'backend-tests-pr-{pr}-{platform[0]}-{platform[1]}-{digest.hexdigest()}'


def prior_archive(key, runs, fetch=ci_reuse.api):
    for run in runs:
        try:
            artifacts = fetch(f'runs/{run}/artifacts?per_page=100')['artifacts']
        except (subprocess.SubprocessError, json.JSONDecodeError):
            continue
        for artifact in sorted(artifacts, key=lambda item: item['id'], reverse=True):
            name, _, attempt = artifact['name'].rpartition('-')
            if name == key and attempt.isdecimal() and not artifact['expired']:
                return run, artifact['id']
    return None


def require_executable(path):
    if not path.is_file() or not os.access(path, os.X_OK):
        raise ValueError(f'Backend test executable missing or not executable: {path}')


def archive(bundle, build, targets, requirements, full):
    nextest = shutil.which(NEXTEST_BIN)
    if nextest is None:
        raise ValueError(f'{NEXTEST_BIN} is not on PATH')
    command = (nextest, 'nextest')
    binaries = json.loads(subprocess.check_output((*command, 'list', '--list-type', 'binaries-only',
                                                    '--message-format', 'json', *build)))
    check_targets(binaries, targets)
    target = ROOT / 'target'
    build_meta = binaries['rust-build-meta']
    check_path('target directory', target, build_meta['target-directory'])
    check_path('build directory', target, build_meta.get('build-directory', build_meta['target-directory']))
    runtime = runtime_paths(requirements)
    for path in runtime.values():
        require_executable(path)
    paths = {path.relative_to(target).as_posix() for path in runtime.values()}
    paths.update(dependency_build_outputs(binaries))
    bundle.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=bundle.parent) as tmp:
        args = []
        if paths:
            config = Path(tmp) / 'nextest.toml'
            includes = (f'{{ path = {json.dumps(path)}, relative-to = "target", on-missing = "error" }}'
                        for path in sorted(paths))
            config.write_text('[profile.default]\narchive.include = [' + ', '.join(includes) + ']\n', encoding='utf-8')
            args = ['--tool-config-file', f'omgui-backend:{config}']
        subprocess.run((*command, 'archive', '--archive-file', bundle / ARCHIVE, *args, *build), check=True)
    (bundle / PLAN).write_text(json.dumps({'targets': sorted(targets), 'requirements': requirements,
                                          'full': full}), encoding='utf-8')
    with ZipFile(bundle / NEXTEST_ZIP, 'w', compression=ZIP_DEFLATED, compresslevel=1) as tool:
        tool.write(nextest, NEXTEST_BIN)


def dependency_build_outputs(binaries):
    tested_packages = {binary['package-id'] for binary in binaries['rust-binaries'].values()}
    return {path for package, path in binaries['rust-build-meta']['build-script-out-dirs'].items()
            if package.startswith('path+file:') and package not in tested_packages}


def check_targets(binaries, targets):
    actual = {key.replace('::', ':', 1) for key, binary in binaries['rust-binaries'].items()
              if binary['kind'] == 'test'}
    integrations.check_targets(set(targets), actual)


def check_path(name, expected, recorded):
    if Path(recorded).resolve() != expected:
        raise ValueError(f'Backend archive {name} is {recorded}; test binaries require {expected}')


def check_archive_metadata(root, cargo, binaries, targets):
    check_path('workspace', root, cargo['workspace_root'])
    check_path('target directory', root / 'target', binaries['rust-build-meta']['target-directory'])
    check_targets(binaries, targets)


def run_omp_smoke(bundle, run, env):
    asset, expected = omp_asset(platform.system(), platform.machine())
    exe = bundle / ('omp.exe' if os.name == 'nt' else 'omp')
    subprocess.run(('curl', '--fail', '--silent', '--show-error', '--location', '--retry', '3',
                    f'{OMP_RELEASE}/{asset}', '-o', exe), check=True)
    with exe.open('rb') as stream:
        if hashlib.file_digest(stream, 'sha256').hexdigest() != expected:
            raise ValueError(f'OMP archive fixture checksum mismatch: {asset}')
    exe.chmod(0o755)
    subprocess.run((*run, '--run-ignored', 'only', '--no-tests', 'fail', '-E',
                    'package(=omgui-mcp) & test(=bridge::tests::real_omp_rpc_smoke)'),
                   env={**env, 'OMGUI_TEST_OMP': str(exe)}, check=True)


def run_archive(bundle, stage):
    plan = json.loads((bundle / PLAN).read_text(encoding='utf-8'))
    with ZipFile(bundle / NEXTEST_ZIP) as tool:
        exe = Path(tool.extract(NEXTEST_BIN, bundle))
    exe.chmod(0o755)
    nextest = (exe, 'nextest')
    subprocess.run((*nextest, 'list', '--archive-file', bundle / ARCHIVE, '--extract-to', ROOT,
                    '--workspace-remap', ROOT, '--list-type', 'binaries-only'),
                   stdout=subprocess.DEVNULL, check=True)
    target = ROOT / 'target'
    metadata = target / 'nextest'
    cargo = metadata / 'cargo-metadata.json'
    binaries = metadata / 'binaries-metadata.json'
    check_archive_metadata(ROOT, json.loads(cargo.read_bytes()), json.loads(binaries.read_bytes()),
                           plan['targets'])
    env = os.environ.copy()
    for name, path in runtime_paths(plan['requirements']).items():
        require_executable(path)
        env[name] = str(path)
    libdir = metadata / 'libdirs' / 'host'
    if libdir.is_dir():
        variable = 'PATH' if os.name == 'nt' else 'LD_LIBRARY_PATH'
        env[variable] = os.pathsep.join(filter(None, (str(libdir), env.get(variable))))
    run = (*nextest, 'run', '--cargo-metadata', cargo, '--binaries-metadata', binaries,
           '--workspace-remap', ROOT, '--target-dir-remap', target, '--no-fail-fast')
    unit = stage == 'unit'
    result = subprocess.run((*run, '-E', 'not kind(test)' if unit else 'kind(test)',
                             '--no-tests', 'fail' if unit and plan['full'] else 'warn'), env=env)
    if unit and plan['requirements']['omp']:
        run_omp_smoke(bundle, run, env)
    if result.returncode:
        raise SystemExit(result.returncode)
