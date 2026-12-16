"""Exercise PR selection against the real workspace graph and registered inputs."""
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

import ci_classification as classification
import ci_electron as electron
import ci_integrations as ci


driver = runpy.run_path(str(Path(__file__).with_name('ci-scope.py')))
scope = driver['scope']


class ElectronSelection(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.metadata = ci.workspace()

    def select(self, *paths, mode='select', native_inputs=None):
        return electron.select(paths, self.metadata, 'pull_request', '', mode, native_inputs)

    def test_desktop_only_keeps_unit_checks_without_the_addon(self):
        paths = ['desktop/features/theme/renderer/theme.css', 'desktop/app/shared/bridge.ts',
                 'desktop/app/shared/ipc.ts',
                 'desktop/features/composer/verify/composer.mjs', 'desktop/build/build.mjs',
                 'desktop/ui/LICENSE-lucide', 'desktop/build/dev.mjs']
        jobs, _, _, native = scope(paths, ci.inventory(), 'pull_request', '', 'select')
        self.assertEqual(jobs, {'electron'})
        for platform in electron.PLATFORMS:
            self.assertEqual(native.command(platform, 'select'), 'none')

    def test_shared_fixtures_run_every_reader(self):
        paths = ['desktop/features/images/verify/image.mjs', 'tooling/driver/fixtures/chat.mjs',
                 'tooling/driver/fixtures/codex.mjs', 'crates/omgui-bus/tests/fixtures/journal/s/log']
        native_inputs = classification.catalog(paths)['native']
        for path in paths[:-1]:
            native = self.select(path, native_inputs=native_inputs)
            for platform in ('linux', 'macos'):
                self.assertEqual(set(native.command(platform, 'select').split()),
                                 {'addon/test.mjs', 'features/images/native/local-image.test.mjs',
                                  'features/projects/native/project-root.test.mjs'})
            self.assertEqual(native.command('windows', 'select'), 'addon/test.mjs')
        self.assertEqual(set(self.select(paths[-1], native_inputs=native_inputs).command('windows', 'select').split()),
                         {'addon/test.mjs', 'features/projects/native/sidebar-projects.test.mjs',
                          'features/sessions/native/sidebar-sessions.test.mjs'})

    def test_platform_specific_tests_and_bindings(self):
        for path, test in (
            ('desktop/addon/src/voice.rs', 'features/voice/native/voice.test.mjs'),
            ('desktop/features/images/native/local-image.test.mjs', 'features/images/native/local-image.test.mjs'),
            ('desktop/features/projects/native/project-root.test.mjs', 'features/projects/native/project-root.test.mjs'),
            ('desktop/features/domain-screens/native/domain-screens.test.mjs', 'features/domain-screens/native/domain-screens.test.mjs'),
            ('desktop/features/usage/native/usage.test.mjs', 'features/usage/native/usage.test.mjs'),
        ):
            with self.subTest(path=path):
                native = self.select(path)
                self.assertEqual(native.command('linux', 'select'), test)
                self.assertEqual(native.command('macos', 'select'), test)
                self.assertEqual(native.command('windows', 'select'), 'none')
                self.assertEqual(native.decision('windows', 'desktop/' + test), ('Skip', 'No enabled Windows cases'))
        diff = 'features/diff/native/project-diff.test.mjs'
        native = self.select('desktop/' + diff)
        self.assertEqual([native.command(platform, 'select') for platform in electron.PLATFORMS], [diff, diff, 'none'])
        self.assertEqual(native.decision('macos', 'desktop/' + diff), ('Skip', 'No enabled macOS cases'))
        files = 'features/files/native/project-files.test.mjs'
        files_tests = {diff, files}
        windows = self.select(electron.FILES + 'windows.rs')
        self.assertEqual(windows.command('linux', 'select'), 'none')
        self.assertEqual(windows.command('macos', 'select'), 'none')
        self.assertEqual(set(windows.command('windows', 'select').split()), files_tests)
        both = self.select(electron.FILES + 'linux.rs', electron.FILES + 'windows.rs')
        for platform in ('linux', 'windows'):
            self.assertEqual(set(both.command(platform, 'select').split()), files_tests)
        self.assertEqual(both.command('macos', 'select'), 'none')
        for path in sorted(electron.MACOS_ONLY):
            with self.subTest(path=path):
                macos = self.select(path)
                self.assertEqual([macos.command(platform, 'select') for platform in electron.PLATFORMS],
                                 ['none', 'none', files])
                self.assertEqual(macos.decision('linux', 'desktop/' + files), ('Skip', 'Changed binding is for another platform'))
        shared = self.select(electron.FILES + 'lib.rs')
        for platform in ('linux', 'windows'):
            self.assertEqual(set(shared.command(platform, 'select').split()), files_tests)
        self.assertEqual(shared.command('macos', 'select'), files)
        caption = self.select('desktop/addon/src/chrome.rs')
        self.assertEqual([caption.command(platform, 'select') for platform in electron.PLATFORMS],
                         ['none', 'addon/test.mjs', 'none'])

    def test_backend_only_and_mixed_production_changes_schedule_the_addon(self):
        for path in ('crates/omgui-settings/src/lib.rs', 'crates/omgui-jam/src/lib.rs',
                     'crates/omgui-harness/src/claude/driver.rs', 'crates/removed/src/lib.rs'):
            with self.subTest(path=path):
                jobs, _, _, native = scope([path], ci.inventory(), 'pull_request', '', 'select')
                self.assertTrue({'rust', 'electron'} <= jobs)
                self.assertIn(path, native.full)
                self.assertEqual(native.decision('macos', 'desktop/features/diff/native/project-diff.test.mjs'),
                                 ('Skip', 'No enabled macOS cases'))
                self.assertEqual(native.decision('macos', 'desktop/features/files/native/project-files.test.mjs'),
                                 ('Run', native.full))
                self.assertEqual(self.select('desktop/features/diff/host/projectDiff.ts', path).command('windows', 'select'), 'full')
        for path in ('crates/omgui-app/tests/jam_board.rs', 'crates/omgui-sandbox-stub/src/main.rs',
                     'crates/omgui-harness/fixtures/omp/native/test.jsonl'):
            self.assertIsNone(self.select(path))
            self.assertEqual(self.select(path, 'desktop/features/theme/renderer/theme.css').command('linux', 'select'), 'none')

    def test_build_edges_reach_the_addon_but_dev_only_edges_do_not(self):
        packages = self.metadata['packages']
        addon = next(pkg for pkg in packages if pkg['name'] == 'omgui-app-node')
        stub = next(pkg for pkg in packages if pkg['name'] == 'omgui-sandbox-stub')
        path = 'crates/omgui-sandbox-stub/src/main.rs'
        for kind in ('dev', 'build'):
            edge = {'name': stub['name'], 'kind': kind, 'path': str(Path(stub['manifest_path']).parent)}
            updated = addon | {'dependencies': [*addon['dependencies'], edge]}
            metadata = self.metadata | {'packages': [updated if pkg is addon else pkg for pkg in packages]}
            reason = electron.dependency_reason([path], metadata)
            if kind == 'dev':
                self.assertIsNone(reason)
            else:
                self.assertIn('omgui-sandbox-stub → omgui-app-node', reason)

    def test_missing_metadata_cannot_skip_the_addon(self):
        with patch.object(ci, 'workspace', side_effect=OSError):
            jobs, _, _, native = scope(['crates/omgui-app/src/lib.rs'], ci.inventory(metadata=self.metadata), 'pull_request', '', 'select')
        self.assertIn('electron', jobs)
        self.assertEqual(native.command('windows', 'select'), 'full')

    def test_unregistered_test_or_stale_input_disables_narrowing(self):
        for inputs in (electron.INPUTS | {'desktop/features/notes/native/unknown.test.mjs': ()},
                       electron.INPUTS | {'desktop/addon/test.mjs': ('tooling/driver/fixtures/missing.mjs',)}):
            with patch.object(electron, 'INPUTS', inputs):
                self.assertEqual(self.select('desktop/features/theme/renderer/theme.css').command('linux', 'select'), 'full')

    def test_summary_explains_platform_decisions_and_escapes_git_paths(self):
        path = 'desktop/features/diff/host/projectDiff.ts'
        native = self.select(path, native_inputs=classification.catalog([path])['native'])
        summary = '\n'.join(driver['native_summary'](native, 'select'))
        self.assertIn('| Test | Linux | Windows | macOS |\n|---|---|---|---|', summary)
        self.assertIn(f'Run: {path} | Run: {path} | Skip: No enabled macOS cases', summary)
        self.assertIn('Skip: No changed dependency or input', summary)
        reason = self.select('desktop/features/notes/native/odd|<file>\nname')
        self.assertIn('odd&#124;&lt;file&gt; name', '\n'.join(driver['native_summary'](reason, 'select')))

    def test_mixed_edits_union_tests_and_shared_inputs_win(self):
        paths = ['desktop/features/diff/host/projectDiff.ts', 'desktop/features/notes/native/notes.test.mjs',
                 electron.FILES + 'linux.rs', 'desktop/features/theme/renderer/theme.css']
        shared_tests = {'features/notes/native/notes.test.mjs', 'features/diff/native/project-diff.test.mjs'}
        native_inputs = classification.catalog(paths)['native']
        for order in (paths, paths[::-1]):
            self.assertEqual(set(self.select(*order, native_inputs=native_inputs).command('linux', 'select').split()),
                             shared_tests | {'features/files/native/project-files.test.mjs'})
            self.assertEqual(set(self.select(*order, native_inputs=native_inputs).command('windows', 'select').split()), shared_tests)
            self.assertEqual(self.select(*order, native_inputs=native_inputs).command('macos', 'select'),
                             'features/notes/native/notes.test.mjs')
            for shared in ('desktop/package-lock.json', 'desktop/addon/build.mjs',
                           'desktop/features/notes/native/new.test.mjs', 'desktop/addon/src/runtime.rs',
                           'crates/omgui-settings/src/lib.rs', '.github/workflows/ci.yml'):
                with self.subTest(shared=shared):
                    self.assertEqual(self.select(*order, shared, native_inputs=native_inputs).command('linux', 'select'), 'full')

    def test_tooling_and_selection_changes_need_no_product_builds(self):
        paths = ['tooling/cli/index.ts', 'tooling/verification/catalog.ts', 'tooling/lint/imports.ts',
                 'tooling/driver/control.mjs', '.github/ci/ci_electron.py', '.github/ci/ci-scope.py',
                 '.github/ci/ci_integrations.py', '.github/ci/test_ci_integrations.py']
        jobs, _, _, native = scope(paths, ci.inventory(), 'pull_request', '', 'select')
        self.assertFalse(jobs)
        self.assertEqual(electron.matrix(paths, native, 'select', 'base'), [])
        mixed = paths + ['desktop/features/notes/native/notes.test.mjs']
        self.assertEqual(self.select(*mixed).command('linux', 'select'), 'features/notes/native/notes.test.mjs')

    def test_tooling_dependencies_do_not_hide_product_changes(self):
        package = 'desktop/package.json'
        lock = 'desktop/package-lock.json'
        old = {'devDependencies': {'electron': '1'}}
        new = {'devDependencies': {'electron': '1', 'parser': '2'}}
        def manifests(root, parser):
            return {package: root | {'scripts': {'lint': 'check'}},
                    lock: {'lockfileVersion': 3, 'packages': {'': root, **parser}}}
        before = manifests(old, {})
        after = manifests(new, {'node_modules/parser': {'dev': True}})
        lean = driver['tooling_change']
        self.assertTrue(lean(before, after))
        self.assertFalse(lean(before, manifests(new, {'node_modules/parser': {'dev': False}})))
        self.assertFalse(lean(before, manifests(new, {'node_modules/parser': {'dev': True, 'hasInstallScript': True}})))
        for change in [{'dependencies': {'react': '2'}}, {'devDependencies': {'electron': '2'}},
                       {'scripts': {'postinstall': 'install'}}]:
            self.assertFalse(lean(before, after | {package: after[package] | change}))
        self.assertFalse(lean(after, before))

    def test_desktop_matrix_only_provisions_consumed_artifacts(self):
        def plan(*paths, native_inputs=None):
            jobs, _, _, native = scope(paths, ci.inventory(), 'pull_request', '', 'select', native_inputs=native_inputs)
            self.assertNotIn('rust', jobs)
            return {row['platform']: row for row in electron.matrix(paths, native, 'select', 'base')}

        css = 'desktop/features/theme/renderer/theme.css'
        unit = 'desktop/app/host/appIdentity.test.ts'
        native = 'desktop/features/voice/native/voice.test.mjs'
        rows = plan(css)
        self.assertEqual(set(rows), {'linux'})
        self.assertTrue(rows['linux']['bundle'])
        self.assertFalse(any(rows['linux'][key] for key in ('addon', 'smoke', 'units', 'typecheck')))
        rows = plan(unit)
        self.assertEqual(set(rows), set(electron.PLATFORMS))
        self.assertTrue(rows['linux']['typecheck'])
        for row in rows.values():
            self.assertTrue(row['units'] and row['base'])
            self.assertFalse(row['bundle'] or row['addon'])
        rows = plan(native)
        self.assertEqual(set(rows), {'linux', 'macos'})
        for row in rows.values():
            self.assertTrue(row['addon'])
            self.assertFalse(row['bundle'] or row['units'] or row['smoke'])
        self.assertEqual([row['check_addon'] for row in rows.values()], [True, False])
        helper = electron.FILES + 'macos.rs'
        rows = {row['platform']: row for row in electron.matrix([helper], self.select(helper), 'select', 'base')}
        self.assertEqual(set(rows), {'macos'})
        self.assertEqual(rows['macos']['native'], 'features/files/native/project-files.test.mjs')
        self.assertTrue(rows['macos']['addon'] and rows['macos']['check_addon'])
        self.assertFalse(rows['macos']['bundle'] or rows['macos']['units'] or rows['macos']['smoke'])
        for row in plan('desktop/addon/test.mjs').values():
            self.assertEqual(row['native'], 'addon/test.mjs')
            self.assertFalse(row['bundle'])
        rows = plan('desktop/features/usage/verify/quota.runtime.mjs')
        self.assertEqual(rows, plan('tooling/driver/fixtures/seed.mjs'))
        self.assertEqual(set(rows), {'linux'})
        self.assertTrue(all(rows['linux'][key] for key in ('bundle', 'addon', 'smoke')))
        self.assertEqual(rows['linux']['native'], 'none')
        self.assertEqual(plan(unit, css, native), plan(native, css, unit))
        diff = 'desktop/features/diff/host/projectDiff.ts'
        rows = plan(diff, native_inputs=classification.catalog([diff])['native'])
        self.assertTrue(rows['linux']['bundle'])
        self.assertFalse(rows['windows']['bundle'] or rows['macos']['bundle'])
        for platform in ('linux', 'windows'):
            self.assertTrue(rows[platform]['units'] and rows[platform]['addon'])
            self.assertEqual(rows[platform]['native'], 'features/diff/native/project-diff.test.mjs')
        self.assertTrue(rows['macos']['units'])
        self.assertFalse(rows['macos']['addon'])
        self.assertEqual(rows['macos']['native'], 'none')

    def test_main_manual_full_and_uncertain_comparisons_force_electron(self):
        for paths, event, ref, mode in [
            (['README.md'], 'push', 'refs/heads/main', 'select'),
            ([], 'workflow_dispatch', '', 'select'),
            (['README.md'], 'pull_request', '', 'full'),
            (None, 'pull_request', '', 'select'),
        ]:
            with self.subTest(event=event, mode=mode):
                jobs, _, _, native = scope(paths, ci.inventory(), event, ref, mode)
                rows = electron.matrix(paths, native, mode, 'base', event, ref)
                self.assertEqual({row['platform'] for row in rows}, set(electron.PLATFORMS))
                for row in rows:
                    self.assertEqual(row['native'], 'full')
                    self.assertTrue(row['units'] and row['bundle'] and row['typecheck'] and row['addon'])
                    self.assertFalse(row['base'])
                    self.assertEqual(row['smoke'], row['platform'] == 'linux')
        preview = self.select('desktop/addon/src/voice.rs', mode='shadow')
        self.assertEqual(preview.command('windows', 'shadow'), 'full')
        self.assertEqual(preview.command('linux', 'shadow'), 'full')
        voice = 'desktop/features/voice/native/voice.test.mjs'
        self.assertEqual(preview.decision('linux', voice)[0], 'Run')
        self.assertEqual(preview.decision('macos', voice)[0], 'Run')
        self.assertEqual(preview.decision('windows', voice)[0], 'Skip')


class ClassificationCoverage(unittest.TestCase):
    def test_new_native_test_is_scheduled_for_its_fixture_and_unreviewed_bindings(self):
        fixture = 'test-data/profile.json'
        binding = electron.FILES + 'windows.rs'
        file = 'desktop/features/future/native/roundtrip.test.mjs'
        helper = 'desktop/features/future/native/profile.mjs'
        unit = 'desktop/features/future/shared/roundtrip.test.ts'
        check = {'file': file, 'tier': 'native'}
        graph = {'checks': [check, {'file': unit, 'tier': 'unit'}],
                 'edges': [(fixture, helper), (helper, file), (fixture, unit)]}
        paths = [fixture, binding]
        actual = electron.native_files() | {file}
        with patch.object(electron, 'native_files', return_value=actual):
            native = electron.select([fixture], None, 'pull_request', '', 'select', {fixture: [file]})
            for platform in electron.PLATFORMS:
                self.assertEqual(native.command(platform, 'select'), file.removeprefix('desktop/'))
            native = electron.select([binding], None, 'pull_request', '', 'select')
            self.assertNotIn(file.removeprefix('desktop/'), native.command('linux', 'select').split())
            self.assertIn(file.removeprefix('desktop/'), native.command('windows', 'select').split())
        rows = electron.matrix([fixture], None, 'select', 'base', unit_input=True)
        self.assertTrue(all(row['units'] and not row['addon'] for row in rows))
        self.assertEqual({row['platform'] for row in rows}, set(electron.PLATFORMS))
        cert = classification.Certificate(paths)
        cert.desktop(graph, rows)
        marked = set(cert.export()['marked'])
        self.assertTrue({platform + ':' + file for platform in electron.PLATFORMS} <= marked)
        self.assertFalse({platform + ':' + file for platform in electron.PLATFORMS} & cert.selected)

    def test_cycle_and_shared_dependency_require_both_consumers(self):
        cert = classification.Certificate(['src'])
        cert.edges['file:src'].add('shared')
        cert.edges['shared'].update(('file:src', 'one', 'two'))
        for name in ('one', 'two', 'unrelated'):
            cert.register(name, name == 'one')
        data = cert.export()
        self.assertEqual(set(data['marked']) & set(data['tests']) - set(data['selected']), {'two'})

    def test_runtime_checks_follow_supported_platforms_including_windows(self):
        files = ['desktop/features/projects/verify/workspace.lifecycle.mjs', 'desktop/features/usage/verify/quota.runtime.mjs']
        graph = {'runtime': files, 'checks': [{'file': files[0], 'platforms': ['linux', 'win32']},
                                             {'file': files[1], 'platforms': ['linux']}]}
        runtime = classification.runtime_files(graph)
        self.assertEqual(runtime, {'linux': files, 'windows': [files[0]], 'macos': []})
        rows = electron.matrix(files, None, 'select', 'base', runtime=runtime)
        self.assertEqual({row['platform'] for row in rows if row['bundle'] and row['smoke'] and row['addon']},
                         {'linux', 'windows'})
        self.assertNotIn('macos', {row['platform'] for row in rows})

    def test_rust_graph_respects_dev_boundaries_and_reviewed_behavior(self):
        tests = ci.inventory()
        for paths in [['crates/omgui-harness/src/claude/driver.rs'], ['crates/omgui-models/src/lib.rs'],
                      ['netd/go.mod'], ['crates/omgui-harness/fixtures/fake-harness.rs']]:
            with self.subTest(paths=paths):
                jobs, plan, _, _ = scope(paths, tests, 'pull_request', '', 'select')
                cert = classification.Certificate(paths)
                cert.backend(ci.workspace(), tests, jobs, plan)
                data = cert.export()
                required = set(data['marked']).intersection(data['tests'])
                self.assertTrue(required)
                self.assertFalse(required - cert.selected)
                if 'claude' in paths[0]:
                    self.assertIn('integration:omgui-harness:claude_driver', required)
                    self.assertNotIn('integration:omgui-app:jam_runner', required)
                if 'models' in paths[0]:
                    self.assertIn('unit:omgui-harness', required)
                    self.assertNotIn('unit:omgui-app', required)


class IntegrationSelection(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tests = ci.inventory()
        cls.metadata = ci.workspace()

    def selected(self, *paths):
        targets, _ = ci.select(self.tests, self.metadata, paths)
        return set(targets)

    def build(self, *paths):
        _, plan, _, _ = scope(paths, self.tests, 'pull_request', '', 'select')
        return ci.build_plan(self.tests, plan, self.metadata)

    def test_units_follow_reverse_dependencies_but_not_behavior_skips(self):
        packages, targets = self.build('crates/omgui-harness/src/claude/driver.rs')
        self.assertTrue({'omgui-harness', 'omgui-app', 'omgui-app-node'} <= packages)
        self.assertNotIn('omgui-app:jam_runner', targets)
        packages, _ = self.build('crates/omgui-models/src/lib.rs')
        self.assertIn('omgui-harness', packages)
        self.assertNotIn('omgui-app', packages)

    def test_runtime_inputs_and_test_owners_keep_unit_coverage(self):
        for path, owner in [
            ('crates/omgui-bus/tests/fixtures/journal/s/journal.loaj', 'omgui-app-node'),
            ('crates/omgui-harness/fixtures/opencode/native.json', 'omgui-p2p'),
            ('crates/omgui-p2p/tests/support/peers.rs', 'omgui-p2p'),
            ('crates/omgui-trust/tests/fixtures/v1_reshared_token.bin', 'omgui-trust'),
        ]:
            with self.subTest(path=path):
                self.assertIn(owner, self.build(path)[0])
        packages, targets = self.build('netd/go.mod')
        self.assertIn('omgui-p2p', packages)
        self.assertIn('omgui-p2p:two_nodes', targets)

    def test_driver_change_keeps_real_consumers_not_scripted_jams(self):
        skipped = {}
        paths = ['crates/omgui-harness/src/claude/driver.rs']
        _, plan, selected, _ = scope(paths, self.tests, 'pull_request', '', 'select', skipped)
        self.assertEqual(set(json.loads(plan)['targets']), set(selected))
        self.assertTrue({'omgui-harness:claude_driver', 'omgui-harness:native',
                         'omgui-updater:updater'} <= selected.keys())
        self.assertTrue({'omgui-app:jam_runner', 'omgui-app:orchestration',
                         'omgui-harness:codex_adapter'}.isdisjoint(selected))
        self.assertIn('claude', skipped['omgui-app:jam_runner'][0])
        codex = self.selected('crates/omgui-harness/src/codex/mapper.rs')
        self.assertIn('omgui-app:sessions', codex)
        self.assertNotIn('omgui-harness:claude_driver', codex)

    def test_stdio_and_omp_consumers_are_not_interchangeable(self):
        stdio = self.selected('crates/omgui-harness/src/kit/rpc.rs')
        self.assertTrue({'omgui-harness:antigravity', 'omgui-harness:acp', 'omgui-harness:omp2',
                         'omgui-harness:claude_driver', 'omgui-mcp:mcp', 'omgui-app:sessions'} <= stdio)
        self.assertNotIn('omgui-app:jam_runner', stdio)
        omp = self.selected('crates/omgui-harness/src/omp/session.rs')
        self.assertTrue({'omgui-app:orchestration', 'omgui-app:live_native_jam',
                         'omgui-harness:omp', 'omgui-harness:native'} <= omp)
        self.assertTrue({'omgui-harness:omp2', 'omgui-app:jam_runner'}.isdisjoint(omp))
        self.assertIn('omgui-harness:omp2', self.selected('crates/omgui-harness/src/omp2/wire.rs'))
        self.assertIn('omgui-harness:native', self.selected('crates/omgui-harness/src/opencode/native.rs'))

    def test_jam_actions_and_snapshots_have_different_readers(self):
        actions = self.selected('crates/omgui-app/src/jam/actions.rs')
        snapshots = self.selected('crates/omgui-app/src/jam/snapshot.rs')
        self.assertTrue({'omgui-app:jam_board', 'omgui-app:jam_actions', 'omgui-app:jam_programs'} <= actions)
        self.assertNotIn('omgui-app:jam_runner', actions)
        self.assertTrue(actions | {'omgui-app:jam_runner', 'omgui-app:orchestration'} <= snapshots)
        self.assertNotIn('omgui-app:decisions', snapshots)

    def test_mixed_changes_never_subtract_other_roots_or_explicit_inputs(self):
        driver = 'crates/omgui-harness/src/claude/driver.rs'
        for path in ('crates/omgui-harness/src/registry.rs', 'crates/omgui-harness/src/testing/scripted.rs',
                     'crates/omgui-harness/src/claude/new.rs', 'crates/omgui-app/src/jam/runner.rs',
                     'crates/omgui-app/tests/common/mod.rs', 'crates/omgui-app/tests/jam_runner.rs',
                     'crates/omgui-app/src/jam/snapshot.rs', 'crates/omgui-settings/src/lib.rs'):
            with self.subTest(path=path):
                expected = self.selected(driver) | self.selected(path)
                self.assertIn('omgui-app:jam_runner', expected)
                self.assertEqual(self.selected(driver, path), expected)
                self.assertEqual(self.selected(path, driver), expected)
        self.assertIn('omgui-app:sessions', self.selected(driver, 'crates/omgui-harness/src/codex/mapper.rs'))

    def test_jam_programs_and_native_callbacks_keep_their_own_consumers(self):
        program = 'crates/omgui-app/src/jam/exec.rs'
        native = 'crates/omgui-app/src/jam/native_board.rs'
        self.assertEqual(self.selected(program), {'omgui-app:jam_programs', 'omgui-app:jam_actions',
                                                  'omgui-app:orchestration'})
        self.assertEqual(self.selected(native), {'omgui-app:live_native_jam', 'omgui-app:orchestration'})
        for other in ('crates/omgui-app/src/jam/runner/native.rs', 'crates/omgui-app/src/jam/board.rs',
                      'crates/omgui-app/tests/jam_runner.rs', 'crates/omgui-app/tests/common/mod.rs'):
            self.assertIn('omgui-app:jam_runner', self.selected(program, native, other))

    def test_windows_excludes_entirely_gated_targets_but_not_mixed_ones(self):
        targets = set(self.tests)
        self.assertEqual(targets - ci.windows_targets(targets, self.metadata), {
            'omgui-app:jam_programs', 'omgui-app:live_broker_lsp', 'omgui-app:live_native_jam',
            'omgui-app:live_pressure_delegates', 'omgui-util:linux_workload',
        })
        self.assertEqual(ci.windows_targets({'omgui-app:jam_programs'}, self.metadata), set())

    def test_tools_follow_compiled_packages_and_runtime_consumers(self):
        def needed(*paths):
            requirements = ci.runtime_requirements(self.tests, *self.build(*paths))
            return {key for key, required in requirements.items() if required}

        self.assertEqual(needed('desktop/addon/src/lib.rs'), set())
        self.assertEqual(needed('crates/omgui-sandbox/tests/sandbox.rs'), {'stub', 'integrations'})
        self.assertEqual(needed('crates/omgui-surfaces/tests/hub.rs'), {'integrations'})
        self.assertEqual(needed('netd/go.mod'), {'netd', 'integrations'})
        self.assertTrue(ci.runtime_requirements(self.tests, {'omgui-p2p'}, set())['netd'])
        for path in ('crates/omgui-mcp/src/bridge/mod.rs', 'crates/omgui-harness/src/omp/rpc.rs',
                     'crates/omgui-harness/src/omp/session.rs', 'crates/omgui-harness/src/kit/rpc.rs'):
            with self.subTest(path=path):
                self.assertIn('omp', needed(path))
        for path in ('crates/omgui-app/tests/common/mod.rs', 'crates/omgui-harness/src/claude/driver.rs'):
            with self.subTest(path=path):
                self.assertNotIn('omp', needed(path))
        self.assertTrue(all(ci.runtime_requirements(self.tests, None, set(self.tests)).values()))

    def test_unreviewed_target_keeps_cargo_coverage(self):
        package = next(p for p in self.metadata['packages'] if p['name'] == 'omgui-app')
        with tempfile.TemporaryDirectory(dir=self.metadata['workspace_root']) as directory:
            source = Path(directory) / 'another.rs'
            source.write_text('const TEXT: &str = include_str!("example.txt");', encoding='utf-8')
            fixture = source.with_name('example.txt')
            fixture.write_text('fixture', encoding='utf-8')
            new = {'name': 'another', 'kind': ['test'], 'src_path': str(source)}
            packages = [p if p != package else p | {'targets': [*p['targets'], new]} for p in self.metadata['packages']]
            metadata = self.metadata | {'packages': packages}
            tests = ci.inventory(metadata=metadata)
            for path in ['crates/omgui-harness/src/claude/driver.rs', 'crates/omgui-app/tests/common/mod.rs',
                         fixture.relative_to(metadata['workspace_root']).as_posix()]:
                selected, _ = ci.select(tests, metadata, [path])
                self.assertIn('omgui-app:another', selected)

    def test_bad_review_cannot_suppress_tests(self):
        packages = {Path(p['manifest_path']).parent: p['name'] for p in self.metadata['packages']}
        review = {'targets': ['omgui-app:jam_actions'], 'uses': ['actions'], 'why': 'human actions'}
        with tempfile.TemporaryDirectory() as directory:
            file = Path(directory) / 'reviews.json'
            for source, reviews in [('jam/missing.rs', [review]), ('jam/actions.rs', [review, review]),
                                    ('jam/actions.rs', [review | {'uses': ['typo']}]),
                                    ('jam/actions.rs', [review | {'uses': []}]),
                                    ('jam/actions.rs', [review | {'targets': ['omgui-app:gone']}])]:
                contract = {'files': {'actions': [source]}, 'reviews': reviews}
                file.write_text(json.dumps({'omgui-app': contract}), encoding='utf-8')
                with self.subTest(contract=contract), self.assertRaises(ValueError):
                    ci.behavior_reviews(self.tests, packages, file)

    def test_registration_matches_cargo_including_custom_harness(self):
        tests = self.tests.copy()
        del tests['omgui-mcp:mcp']
        with self.assertRaisesRegex(ValueError, 'Unregistered.*omgui-mcp:mcp'):
            ci.select(tests, self.metadata, None)
        with self.assertRaisesRegex(ValueError, 'Stale.*removed'):
            ci.select(self.tests | {'omgui-app:removed': {}}, self.metadata, [])

    def test_leaf_and_transitive_consumers(self):
        theme = self.selected('crates/omgui-theme/src/lib.rs')
        self.assertIn('omgui-theme:theme_files', theme)
        self.assertNotIn('omgui-app:jam_runner', theme)
        affected = self.selected('crates/omgui-settings/src/lib.rs')
        self.assertIn('omgui-harness:omp', affected)
        self.assertIn('omgui-surfaces:hub', affected)
        self.assertIn('omgui-app:jam_runner', affected)

    def test_dev_edges_stop_at_test_owner(self):
        affected = self.selected('crates/omgui-models/src/lib.rs')
        self.assertIn('omgui-harness:omp', affected)
        self.assertNotIn('omgui-app:jam_runner', affected)

    def test_test_file_and_shared_fixture_union(self):
        self.assertEqual(self.selected('crates/omgui-harness/tests/omp.rs'), {'omgui-harness:omp'})
        moved = self.selected('crates/omgui-harness/fixtures/claude/native/old.jsonl',
                              'crates/omgui-harness/fixtures/omp/native/new.jsonl')
        self.assertEqual(moved, {'omgui-harness:claude_driver', 'omgui-harness:native', 'omgui-harness:omp'})
        self.assertIn('omgui-app:jam_runner', self.selected('crates/omgui-app/tests/common/mod.rs'))
        self.assertEqual(self.selected('crates/omgui-harness/fixtures/fake-harness.rs'), {
            'omgui-app:orchestration', 'omgui-app:sessions', 'omgui-mcp:mcp',
            'omgui-harness:acp', 'omgui-harness:antigravity', 'omgui-harness:codex_adapter',
            'omgui-harness:omp', 'omgui-harness:omp2', 'omgui-harness:rpc',
        })

    def test_runtime_inputs_cross_job_and_language_boundaries(self):
        jobs, _, selected, _ = scope(['netd/go.mod'], self.tests, 'pull_request', '', 'select')
        self.assertTrue({'rust', 'go'} <= jobs)
        self.assertTrue({'omgui-net:ipc', 'omgui-remote:remote'} <= selected.keys())
        self.assertIn('omgui-sandbox:sandbox', self.selected('crates/omgui-sandbox-stub/src/main.rs'))
        jobs, _, _, _ = scope(['desktop/assets/tray.png'], self.tests, 'pull_request', '', 'select')
        self.assertNotIn('rust', jobs)

    def test_full_overrides_before_job_gating(self):
        for paths, event, ref, mode in [
            (['README.md'], 'push', 'refs/heads/main', 'select'),
            ([], 'workflow_dispatch', '', 'select'),
            (['README.md'], 'pull_request', '', 'full'),
            (None, 'pull_request', '', 'select'),
            (['Cargo.lock'], 'pull_request', '', 'select'),
            (['crates/removed/src/lib.rs'], 'pull_request', '', 'select'),
            (['crates/omgui-app/Cargo.toml'], 'pull_request', '', 'select'),
        ]:
            with self.subTest(paths=paths, event=event, mode=mode):
                jobs, plan, selected, _ = scope(paths, self.tests, event, ref, mode)
                self.assertIn('rust', jobs)
                self.assertEqual(plan, 'full')
                self.assertEqual(selected.keys(), self.tests.keys())

    def test_shadow_reports_subset_without_skipping(self):
        _, plan, selected, _ = scope(['crates/omgui-surfaces/tests/hub.rs'], self.tests, 'pull_request', '', 'shadow')
        self.assertEqual(plan, 'full')
        self.assertEqual(set(selected), {'omgui-surfaces:hub'})

    def test_empty_selection_is_not_a_missing_or_invalid_plan(self):
        jobs, plan, _, _ = scope(['desktop/addon/src/lib.rs'], self.tests, 'pull_request', '', 'select')
        self.assertTrue({'rust', 'electron'} <= jobs)
        self.assertEqual(ci.build_plan(self.tests, plan, self.metadata), ({'omgui-app-node'}, set()))
        for invalid in ['', 'null', '[', '[]', '{"packages":[],"targets":[]}',
                        '{"packages":["gone"],"targets":[]}',
                        '{"packages":["omgui-app"],"targets":["omgui-app:gone"]}',
                        '{"packages":["omgui-app"],"targets":["omgui-theme:recipes"]}']:
            self.assertEqual(ci.build_plan(self.tests, invalid, self.metadata), (None, self.tests.keys()))

    def test_mixed_integration_only_edits_build_just_their_owners(self):
        packages, targets = self.build('crates/omgui-surfaces/tests/hub.rs', 'crates/omgui-harness/tests/omp.rs')
        self.assertEqual(packages, {'omgui-harness', 'omgui-surfaces'})
        self.assertEqual(targets, {'omgui-surfaces:hub', 'omgui-harness:omp'})

    def test_invalid_inputs_cannot_silently_miss_git_paths(self):
        with tempfile.TemporaryDirectory() as directory:
            registry = Path(directory) / 'inventory.json'
            entry = self.tests['omgui-net:ipc']
            for inputs in [['./netd/go.mod'], ['netd'], ['netd/missing-input.go'], 'netd/go.mod']:
                registry.write_text(json.dumps([entry | {'inputs': inputs}]), encoding='utf-8')
                with self.subTest(inputs=inputs), self.assertRaises(ValueError):
                    ci.inventory(registry)
            registry.write_text(json.dumps([entry, entry]), encoding='utf-8')
            with self.assertRaisesRegex(ValueError, 'duplicate'):
                ci.inventory(registry)

    def test_behavior_policy_cannot_filter_itself_or_main(self):
        for paths, event, ref in [(['.github/ci/integration-behaviors.json'], 'pull_request', ''),
                                  (['crates/omgui-harness/src/claude/driver.rs'], 'push', 'refs/heads/main')]:
            _, plan, selected, _ = scope(paths, self.tests, event, ref, 'select')
            self.assertEqual(plan, 'full')
            self.assertEqual(selected.keys(), self.tests.keys())
