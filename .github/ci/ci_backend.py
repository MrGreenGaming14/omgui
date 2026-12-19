import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile
from time import monotonic
from zipfile import ZIP_DEFLATED, ZipFile

import ci_reuse
from evidence import record, report

ROOT = Path(__file__).resolve().parents[2]
ARCHIVE = 'backend.tar.zst'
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


def build_environment(*, include_go=True):
    flags = {key: value for key, value in os.environ.items()
             if key.startswith(('CARGO_BUILD_', 'CARGO_PROFILE_', 'CARGO_TARGET_', 'CARGO_ENCODED_', 'CMAKE_'))
             or (include_go and key.startswith(('GO', 'CGO_')))
             or key in {'RUSTFLAGS', 'RUSTC', 'CARGO_HOME', 'CARGO_INCREMENTAL', 'CC', 'CXX', 'CFLAGS', 'CXXFLAGS', 'LDFLAGS'}}
    compiler = (subprocess.check_output(('rustc', '-vV'), text=True),
                subprocess.check_output(('cargo', '-V'), text=True))
    image = [os.environ[key] for key in ('RUNNER_OS', 'RUNNER_ARCH', 'ImageOS', 'ImageVersion')]
    return json.dumps([str(ROOT), image, compiler, flags], sort_keys=True).encode()


def cache_key():
    digest = hashlib.sha256(os.environ['RUST_INPUTS'].encode())
    digest.update(build_environment())
    return f"backend-tests-{os.environ['RUNNER_OS']}-{os.environ['RUNNER_ARCH']}-{digest.hexdigest()}"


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


def archive(bundle, build, plan):
    nextest = shutil.which(NEXTEST_BIN)
    if nextest is None:
        raise ValueError(f'{NEXTEST_BIN} is not on PATH')
    command = (nextest, 'nextest')
    messages = subprocess.check_output((*command, 'list', '--list-type', 'binaries-only',
                                        '--cargo-message-format', 'json-render-diagnostics',
                                        '--message-format', 'json', *build)).splitlines()
    binaries = json.loads(messages.pop())
    target = ROOT / 'target'
    check_build_paths(target, binaries)
    runtime = runtime_paths(plan)
    for path in runtime.values():
        require_executable(path)
    paths = {path.relative_to(target).as_posix() for path in runtime.values()}
    paths.update(dependency_build_outputs(target, map(json.loads, messages), binaries))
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
    with ZipFile(bundle / NEXTEST_ZIP, 'w', compression=ZIP_DEFLATED, compresslevel=1) as tool:
        tool.write(nextest, NEXTEST_BIN)


def dependency_build_outputs(target, messages, binaries):
    archived = set(binaries['rust-build-meta']['build-script-out-dirs'].values())
    return {Path(message['out_dir']).relative_to(target).as_posix() for message in messages
            if message['reason'] == 'build-script-executed' and message['package_id'].startswith('path+file:')} - archived


def check_path(name, expected, recorded):
    if Path(recorded).resolve() != expected:
        raise ValueError(f'Backend archive {name} is {recorded}; test binaries require {expected}')


def check_build_paths(target, binaries):
    build = binaries['rust-build-meta']
    check_path('target directory', target, build['target-directory'])
    check_path('build directory', target, build.get('build-directory', build['target-directory']))


def check_archive_metadata(root, cargo, binaries):
    check_path('workspace', root, cargo['workspace_root'])
    check_build_paths(root / 'target', binaries)


def run_omp_smoke(bundle, run, env):
    asset, expected = omp_asset(platform.system(), platform.machine())
    exe = bundle / ('omp.exe' if os.name == 'nt' else 'omp')
    subprocess.run(('curl', '--fail', '--silent', '--show-error', '--location', '--retry', '3',
                    f'{OMP_RELEASE}/{asset}', '-o', exe), check=True)
    with exe.open('rb') as stream:
        if hashlib.file_digest(stream, 'sha256').hexdigest() != expected:
            raise ValueError(f'OMP archive fixture checksum mismatch: {asset}')
    exe.chmod(0o755)
    start = monotonic()
    proc = subprocess.run((*run, '--run-ignored', 'only', '--no-tests', 'fail', '-E',
                          'package(=omgui-app) & test(=bridge::tests::real_omp_rpc_smoke)'),
                          env={**env, 'OMGUI_TEST_OMP': str(exe)})
    report('cargo:omgui-app:real_omp_rpc_smoke', 'passed' if not proc.returncode else 'failed', (monotonic() - start) * 1000)
    proc.check_returncode()


def passed_binaries(events, stage, observe=None):
    for line in events:
        event = json.loads(line)
        if event['type'] != 'suite' or event['event'] not in ('ok', 'failed'):
            continue
        info = event['nextest']
        if (info['kind'] == 'test') == (stage == 'integration'):
            name = f"cargo:{info['crate']}:{stage}s:{info['test_binary']}"
            history_id = f"{name}:{info['kind']}"
            if event['event'] == 'failed':
                if observe:
                    observe(history_id, 'failed', event['exec_time'] * 1000)
            elif event['passed'] and not event['filtered_out']:
                if observe:
                    observe(history_id, 'passed', event['exec_time'] * 1000)
                yield name


def empty_units(cargo, binaries, passed, env):
    packages = {p['id']: p['name'] for p in cargo['packages']}
    for binary in binaries['rust-binaries'].values():
        if binary['kind'] == 'test':
            continue
        name = f"cargo:{packages[binary['package-id']]}:units:{binary['binary-name']}"
        if name in passed:
            continue
        exe = binary['binary-path']
        listing = subprocess.check_output([exe, '--list', '--format', 'terse'], env=env)
        if not listing.strip():
            output = subprocess.check_output([exe], env=env)
            if b'test result: ok. 0 passed; 0 failed; 0 ignored;' in output:
                yield name


def add_host_libraries(env, libdir, system):
    variable = {'Windows': 'PATH', 'Darwin': 'DYLD_FALLBACK_LIBRARY_PATH'}.get(system, 'LD_LIBRARY_PATH')
    env[variable] = os.pathsep.join(filter(None, (str(libdir), env.get(variable))))


def run_stage(run, stage, plan, bundle, env, workspace, builds):
    unit = stage == 'unit'
    command = (*run, '-E', 'not kind(test)' if unit else 'kind(test)', '--message-format', 'libtest-json-plus',
               '--no-tests', 'fail' if unit and plan['packages'] == 'all' else 'warn')
    with subprocess.Popen(command, stdout=subprocess.PIPE, env={**env, 'NEXTEST_EXPERIMENTAL_LIBTEST_JSON': '1'}) as result:
        passed = set(passed_binaries(result.stdout, stage, report))
    if result.returncode:
        raise SystemExit(result.returncode)
    if unit and plan['omp']:
        run_omp_smoke(bundle, run, env)
    if unit:
        passed.update(empty_units(workspace, builds, passed, env))
    record(passed)


def run_archive(bundle, stage, plan):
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
    workspace = json.loads(cargo.read_bytes())
    builds = json.loads(binaries.read_bytes())
    check_archive_metadata(ROOT, workspace, builds)
    env = os.environ.copy()
    for name, path in runtime_paths(plan).items():
        require_executable(path)
        env[name] = str(path)
    libdir = metadata / 'libdirs' / 'host'
    if libdir.is_dir():
        add_host_libraries(env, libdir, platform.system())
    run = (*nextest, 'run', '--cargo-metadata', cargo, '--binaries-metadata', binaries,
           '--workspace-remap', ROOT, '--target-dir-remap', target, '--no-fail-fast')
    run_stage(run, stage, plan, bundle, env, workspace, builds)


def run_workspace(build, stage, plan):
    nextest = shutil.which(NEXTEST_BIN)
    if nextest is None:
        raise ValueError(f'{NEXTEST_BIN} is not on PATH')
    command = (nextest, 'nextest')
    env = os.environ.copy()
    for name, path in runtime_paths(plan).items():
        require_executable(path)
        env[name] = str(path)
    workspace = json.loads(subprocess.check_output(('cargo', 'metadata', '--format-version=1', '--locked', '--no-deps')))
    builds = json.loads(subprocess.check_output((*command, 'list', '--list-type', 'binaries-only',
                                                 '--message-format', 'json', *build)))
    sysroot = Path(subprocess.check_output(('rustc', '--print', 'sysroot'), text=True).strip()) / 'lib'
    if sysroot.is_dir():
        add_host_libraries(env, sysroot, platform.system())
    for relative in builds['rust-build-meta'].get('base-output-directories', ()):
        libdir = Path(builds['rust-build-meta']['target-directory']) / relative
        if libdir.is_dir():
            add_host_libraries(env, libdir, platform.system())
    run = (*command, 'run', *build, '--no-fail-fast')
    with tempfile.TemporaryDirectory() as tmp:
        run_stage(run, stage, plan, Path(tmp), env, workspace, builds)
