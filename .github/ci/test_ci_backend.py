import os
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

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
        binaries = {
            'rust-build-meta': {'build-script-out-dirs': {
                harness: 'ci/build/omgui-harness-9ac1/out',
                app: 'ci/build/omgui-app-5678/out',
            }},
            'rust-binaries': {'omgui-app::sessions': {'package-id': app, 'kind': 'test'}},
        }
        self.assertEqual(dependency_build_outputs(binaries), {'ci/build/omgui-harness-9ac1/out'})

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
