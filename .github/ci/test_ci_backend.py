from importlib import import_module
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import ci_backend
from ci_backend import add_host_libraries, check_archive_metadata, dependency_build_outputs, omp_asset, prior_archive


class ArchiveMetadataTests(unittest.TestCase):
    def test_direct_unit_executables_find_archived_libraries_before_existing_paths(self):
        for system, key in (('Darwin', 'DYLD_FALLBACK_LIBRARY_PATH'), ('Linux', 'LD_LIBRARY_PATH'), ('Windows', 'PATH')):
            with self.subTest(system=system):
                env = {key: 'existing'}
                add_host_libraries(env, Path('host'), system)
                self.assertEqual(env, {key: os.pathsep.join(('host', 'existing'))})

    def test_each_runner_gets_its_own_pinned_omp_binary(self):
        self.assertEqual(omp_asset('Linux', 'x86_64')[0], 'omp-linux-x64')
        self.assertEqual(omp_asset('Windows', 'AMD64')[0], 'omp-windows-x64.exe')
        self.assertEqual(omp_asset('Darwin', 'arm64')[0], 'omp-darwin-arm64')
        for system, machine in (('Darwin', 'x86_64'), ('Linux', 'aarch64')):
            with self.assertRaisesRegex(ValueError, f'No pinned OMP binary for {system} {machine}'):
                omp_asset(system, machine)

    def test_go_setup_only_changes_the_backend_archive_not_rust_artifacts(self):
        rust = import_module('ci-rust')
        env = dict(RUST_INPUTS='plan', RUNNER_OS='Linux', RUNNER_ARCH='X64', ImageOS='ubuntu',
                   ImageVersion='1', NODE_VERSION='22')
        metadata = dict(workspace_root=str(ci_backend.ROOT), packages=[])

        def output(command, **kwargs):
            return b'tree' if command[0] == 'git' else 'compiler'

        with (patch.dict(os.environ, env, clear=True), patch.object(rust, 'workspace', return_value=metadata),
              patch.object(ci_backend.subprocess, 'check_output', side_effect=output)):
            archive = ci_backend.cache_key()
            for package in ('omgui-app-node', 'omgui-sandbox-stub'):
                key = rust.artifact_key(package, 'ci')
                for name in ('GOROOT', 'GOTOOLCHAIN', 'CGO_ENABLED'):
                    with self.subTest(package=package, name=name), patch.dict(os.environ, {name: 'changed'}):
                        self.assertEqual(key, rust.artifact_key(package, 'ci'))
                        self.assertNotEqual(archive, ci_backend.cache_key())
                with patch.dict(os.environ, RUSTFLAGS='-Cdebuginfo=0'):
                    self.assertNotEqual(key, rust.artifact_key(package, 'ci'))

    def test_archive_identity_crosses_refs_but_not_build_inputs(self):
        env = dict(RUST_INPUTS='plan', RUNNER_OS='Linux', RUNNER_ARCH='X64', ImageOS='ubuntu',
                   ImageVersion='1', RUSTFLAGS='-Cdebuginfo=0', GITHUB_REF='refs/pull/8/merge')
        with (patch.dict(os.environ, env, clear=True),
              patch.object(ci_backend.subprocess, 'check_output', return_value='compiler') as compiler):
            key = ci_backend.cache_key()
            os.environ['GITHUB_REF'] = 'refs/heads/gh-readonly-queue/main/pr-8'
            self.assertEqual(key, ci_backend.cache_key())
            for name in ('RUST_INPUTS', 'RUNNER_OS', 'RUNNER_ARCH', 'ImageOS', 'ImageVersion', 'RUSTFLAGS'):
                with self.subTest(name=name), patch.dict(os.environ, {name: 'different'}):
                    self.assertNotEqual(key, ci_backend.cache_key())
            compiler.return_value = 'another compiler'
            self.assertNotEqual(key, ci_backend.cache_key())

    def test_only_a_live_exact_archive_from_a_verified_run_can_be_reused(self):
        def fetch(path):
            return {'artifacts': [
                dict(id=8, name='backend-key-3', expired=True),
                dict(id=7, name='backend-key-other-2', expired=False),
                dict(id=6, name='backend-key-2', expired=False),
                dict(id=5, name='backend-key-1', expired=False),
            ]}
        self.assertEqual(prior_archive('backend-key', [42], fetch), (42, 6))
        self.assertIsNone(prior_archive('backend-key', [], fetch))
        self.assertIsNone(prior_archive('backend', [42], fetch))

    def test_preserves_generated_fixtures_of_dependency_only_packages(self):
        harness = 'path+file:///checkout/crates/omgui-harness#0.1.0'
        app = 'path+file:///checkout/crates/omgui-app#0.1.0'
        target = Path('checkout/target')
        messages = [
            dict(reason='build-script-executed', package_id=harness, out_dir=str(target / 'ci/build/omgui-harness-9ac1/out')),
            dict(reason='build-script-executed', package_id=app, out_dir=str(target / 'ci/build/omgui-app-5678/out')),
            dict(reason='build-script-executed', package_id='registry+https://example.org#dep', out_dir=str(target / 'ci/build/dep/out')),
            dict(reason='build-finished', success=True),
        ]
        binaries = {'rust-build-meta': {'build-script-out-dirs': {app: 'ci/build/omgui-app-5678/out'}}}
        self.assertEqual(dependency_build_outputs(target, messages, binaries), {'ci/build/omgui-harness-9ac1/out'})

    def test_rejects_fixture_and_generated_paths_from_another_checkout(self):
        with TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            other = root / 'other'
            target = root / 'target'
            for workspace, archive_target, build, message in (
                (other, target, target, 'archive workspace'),
                (root, other / 'target', target, 'archive target directory'),
                (root, target, other / 'build', 'archive build directory'),
            ):
                with self.subTest(workspace=workspace, target=archive_target, build=build):
                    cargo = {'workspace_root': str(workspace)}
                    binaries = {'rust-build-meta': {'target-directory': str(archive_target), 'build-directory': str(build)}}
                    with self.assertRaisesRegex(ValueError, message):
                        check_archive_metadata(root, cargo, binaries)

    def test_run_workspace_executes_nextest_in_place_with_host_libraries(self):
        with TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            sysroot = root / 'sysroot'
            (sysroot / 'lib').mkdir(parents=True)
            deps = root / 'target' / 'ci' / 'deps'
            deps.mkdir(parents=True)
            cargo = {'packages': [{'id': 'pkg', 'name': 'demo'}]}
            builds = {
                'rust-build-meta': {'target-directory': str(root / 'target'), 'base-output-directories': ['ci/deps']},
                'rust-binaries': {},
            }
            captured = {}

            def fake_output(cmd, **kwargs):
                if cmd[:2] == ('cargo', 'metadata'):
                    return json.dumps(cargo).encode()
                if cmd[:2] == ('rustc', '--print'):
                    return str(sysroot) + '\n'
                return json.dumps(builds).encode()

            def fake_stage(run, stage, plan, bundle, env, workspace, binaries):
                captured.update(run=run, stage=stage, env=env, workspace=workspace, binaries=binaries)

            with (patch.object(ci_backend.shutil, 'which', return_value='/usr/bin/cargo-nextest'),
                  patch.object(ci_backend.subprocess, 'check_output', side_effect=fake_output),
                  patch.object(ci_backend.platform, 'system', return_value='Darwin'),
                  patch.object(ci_backend, 'run_stage', side_effect=fake_stage)):
                ci_backend.run_workspace(['--locked', '--cargo-profile', 'ci', '-p', 'demo'], 'unit',
                                         {'packages': ['demo'], 'stub': False, 'netd': False, 'omp': False})

            self.assertEqual(captured['run'], ('/usr/bin/cargo-nextest', 'nextest', 'run',
                                               '--locked', '--cargo-profile', 'ci', '-p', 'demo', '--no-fail-fast'))
            self.assertEqual(captured['stage'], 'unit')
            dyld = captured['env']['DYLD_FALLBACK_LIBRARY_PATH'].split(os.pathsep)
            self.assertIn(str(deps), dyld)
            self.assertIn(str(sysroot / 'lib'), dyld)
