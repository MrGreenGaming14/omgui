"""Exercise PR selection against the real workspace graph and registered inputs."""
from functools import cache
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

import ci_electron as electron
import ci_integrations as ci


driver = runpy.run_path(str(Path(__file__).with_name('ci-scope.py')))
scope = driver['scope']


def setUpModule():
    # All selector matrices use the same checkout; restore discovery after this suite.
    unittest.enterModuleContext(patch.object(ci, 'workspace', cache(ci.workspace)))


class ElectronSelection(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.metadata = ci.workspace()

    def select(self, *paths, mode='select'):
        return electron.select(paths, self.metadata, 'pull_request', '', mode)

    def test_desktop_only_keeps_unit_checks_without_the_addon(self):
        paths = ['desktop/renderer/theme.css', 'desktop/host/bridge.ts', 'desktop/shared/ipc.ts',
                 'desktop/smoke.mjs', 'desktop/composer-smoke.mjs', 'desktop/build.mjs']
        jobs, _, _, native = scope(paths, ci.inventory(), 'pull_request', '', 'select')
        self.assertEqual(jobs, {'electron'})
        for platform in electron.PLATFORMS:
            self.assertEqual(native.command(platform, 'select'), 'none')

    def test_shared_fixtures_run_every_reader(self):
        for path in ('desktop/image-smoke.mjs', 'desktop/chat-smoke-fixture.mjs',
                     'desktop/smoke-codex.mjs', 'desktop/smoke-checkpoint.mjs'):
            self.assertEqual(self.select(path).command('linux', 'select').split(),
                             ['native/local-image.test.mjs', 'native/project-root.test.mjs', 'native/test.mjs'])
        self.assertEqual(self.select('crates/omgui-bus/tests/fixtures/journal/s/log').command('windows', 'select').split(),
                         ['native/sidebar-projects.test.mjs', 'native/sidebar-sessions.test.mjs', 'native/test.mjs'])

    def test_platform_specific_tests_and_bindings(self):
        readers = {
            'desktop/host/projectDiff.ts': 'project-diff',
            'crates/omgui-app-node/src/voice.rs': 'voice',
            'desktop/native/local-image.test.mjs': 'local-image',
            'desktop/native/project-root.test.mjs': 'project-root',
            'desktop/native/domain-screens.test.mjs': 'domain-screens',
            'desktop/native/usage.test.mjs': 'usage',
        }
        for path, target in readers.items():
            with self.subTest(path=path):
                native = self.select(path)
                self.assertEqual(native.command('linux', 'select'), f'native/{target}.test.mjs')
                self.assertEqual(native.command('windows', 'select'), 'none')
        windows = self.select(electron.FILES + 'windows.rs')
        self.assertEqual(windows.command('linux', 'select'), 'none')
        self.assertEqual(windows.command('windows', 'select'), 'native/project-files.test.mjs')
        both = self.select(electron.FILES + 'linux.rs', electron.FILES + 'windows.rs')
        self.assertEqual(both.command('linux', 'select'), 'native/project-diff.test.mjs native/project-files.test.mjs')
        self.assertEqual(both.command('windows', 'select'), 'native/project-files.test.mjs')
        for path in sorted(electron.MACOS_ONLY):
            with self.subTest(path=path):
                macos = self.select(path)
                self.assertEqual([macos.command(platform, 'select') for platform in electron.PLATFORMS], ['none', 'none'])
        shared = self.select(electron.FILES + 'lib.rs')
        self.assertEqual(shared.command('linux', 'select'), 'native/project-diff.test.mjs native/project-files.test.mjs')
        self.assertEqual(shared.command('windows', 'select'), 'native/project-files.test.mjs')

    def test_backend_only_and_mixed_production_changes_schedule_the_addon(self):
        for path in ('crates/omgui-settings/src/lib.rs', 'crates/omgui-jam/src/lib.rs',
                     'crates/omgui-harness/src/claude/driver.rs', 'crates/removed/src/lib.rs'):
            with self.subTest(path=path):
                jobs, _, _, native = scope([path], ci.inventory(), 'pull_request', '', 'select')
                self.assertTrue({'rust', 'electron'} <= jobs)
                self.assertIn(path, native.full)
                self.assertEqual(self.select('desktop/host/projectDiff.ts', path).command('windows', 'select'), 'full')
        for path in ('crates/omgui-app/tests/jam_board.rs', 'crates/omgui-sandbox-stub/src/main.rs',
                     'crates/omgui-harness/fixtures/omp/native/test.jsonl'):
            self.assertIsNone(self.select(path))
            self.assertEqual(self.select(path, 'desktop/renderer/theme.css').command('linux', 'select'), 'none')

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
            jobs, _, _, native = scope(['crates/omgui-app/src/lib.rs'], ci.inventory(), 'pull_request', '', 'select')
        self.assertIn('electron', jobs)
        self.assertEqual(native.command('windows', 'select'), 'full')

    def test_unregistered_test_or_stale_input_disables_narrowing(self):
        for inputs in (electron.INPUTS | {'unknown.test.mjs': ()},
                       electron.INPUTS | {'test.mjs': ('desktop/missing-fixture.mjs',)}):
            with patch.object(electron, 'INPUTS', inputs):
                self.assertEqual(self.select('desktop/renderer/theme.css').command('linux', 'select'), 'full')

    def test_summary_explains_platform_decisions_and_escapes_git_paths(self):
        native = self.select('desktop/host/projectDiff.ts')
        summary = '\n'.join(driver['native_summary'](native, 'select'))
        self.assertIn('Run: desktop/host/projectDiff.ts | Skip: No enabled Windows cases', summary)
        self.assertIn('Skip: No changed dependency or input', summary)
        reason = self.select('desktop/native/odd|<file>\nname')
        self.assertIn('odd&#124;&lt;file&gt; name', '\n'.join(driver['native_summary'](reason, 'select')))

    def test_mixed_edits_union_tests_and_shared_inputs_win(self):
        paths = ['desktop/host/projectDiff.ts', 'desktop/native/notes.test.mjs',
                 electron.FILES + 'linux.rs', 'desktop/renderer/theme.css']
        for order in (paths, paths[::-1]):
            self.assertEqual(self.select(*order).command('linux', 'select').split(), [
                'native/notes.test.mjs', 'native/project-diff.test.mjs', 'native/project-files.test.mjs'])
            self.assertEqual(self.select(*order).command('windows', 'select'), 'native/notes.test.mjs')
            for shared in ('desktop/package-lock.json', 'desktop/native/build.mjs', 'desktop/native/new.test.mjs',
                           'crates/omgui-app-node/src/runtime.rs', 'crates/omgui-settings/src/lib.rs',
                           'scripts/ci_electron.py', '.github/workflows/ci.yml'):
                with self.subTest(shared=shared):
                    self.assertEqual(self.select(*order, shared).command('linux', 'select'), 'full')

    def test_main_manual_full_and_uncertain_comparisons_force_electron(self):
        for paths, event, ref, mode in [
            (['README.md'], 'push', 'refs/heads/main', 'select'),
            ([], 'workflow_dispatch', '', 'select'),
            (['README.md'], 'pull_request', '', 'full'),
            (None, 'pull_request', '', 'select'),
        ]:
            with self.subTest(event=event, mode=mode):
                jobs, _, _, native = scope(paths, ci.inventory(), event, ref, mode)
                self.assertIn('electron', jobs)
                for platform in electron.PLATFORMS:
                    self.assertEqual(native.command(platform, mode), 'full')
        preview = self.select('crates/omgui-app-node/src/voice.rs', mode='shadow')
        self.assertEqual(preview.command('windows', 'shadow'), 'full')
        self.assertEqual(preview.command('linux', 'shadow'), 'full')
        self.assertEqual(preview.decision('linux', 'voice.test.mjs')[0], 'Run')
        self.assertEqual(preview.decision('windows', 'voice.test.mjs')[0], 'Skip')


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
            ('experiments/astryx-workspace/exercise.rs', 'omgui-surfaces'),
            ('docs/themes.md', 'omgui-theme'),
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

        self.assertEqual(needed('crates/omgui-app-node/src/lib.rs'), set())
        self.assertEqual(needed('docs/themes.md'), {'integrations'})
        self.assertEqual(needed('crates/omgui-sandbox/tests/sandbox.rs'), {'stub', 'integrations'})
        self.assertEqual(needed('crates/omgui-surfaces/tests/hub.rs'), {'remote_video', 'integrations'})
        self.assertEqual(needed('netd/go.mod'), {'netd', 'integrations'})
        self.assertTrue(ci.runtime_requirements(self.tests, {'omgui-p2p'}, set())['netd'])
        for path in ('crates/omgui-mcp/src/bridge/mod.rs', 'crates/omgui-harness/src/omp/rpc.rs',
                     'crates/omgui-harness/src/omp/session.rs', 'crates/omgui-harness/src/kit/rpc.rs'):
            with self.subTest(path=path):
                self.assertIn('omp', needed(path))
        for path in ('crates/omgui-app/tests/common/mod.rs', 'crates/omgui-harness/src/claude/driver.rs'):
            with self.subTest(path=path):
                self.assertNotIn('omp', needed(path))
        full = ci.runtime_requirements(self.tests, None, set(self.tests))
        self.assertEqual({key for key, required in full.items() if required},
                         {'netd', 'stub', 'omp', 'remote_video', 'integrations'})

    def test_unreviewed_target_keeps_cargo_coverage(self):
        package = next(p for p in self.metadata['packages'] if p['name'] == 'omgui-app')
        new = {'name': 'another', 'kind': ['test'],
               'src_path': str(Path(package['manifest_path']).parent / 'tests/another.rs')}
        packages = [p if p != package else p | {'targets': [*p['targets'], new]} for p in self.metadata['packages']]
        selected, _ = ci.select(self.tests | {'omgui-app:another': {}}, self.metadata | {'packages': packages},
                                ['crates/omgui-harness/src/claude/driver.rs'])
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
        jobs, _, selected, _ = scope(['docs/themes.md'], self.tests, 'pull_request', '', 'select')
        self.assertIn('rust', jobs)
        self.assertEqual(set(selected), {'omgui-theme:theme_docs'})
        jobs, _, _, _ = scope(['docs/install.md'], self.tests, 'pull_request', '', 'select')
        self.assertNotIn('rust', jobs)

    def test_full_overrides_before_job_gating(self):
        for paths, event, ref, mode in [
            (['README.md'], 'push', 'refs/heads/main', 'select'),
            ([], 'workflow_dispatch', '', 'select'),
            (['README.md'], 'pull_request', '', 'full'),
            (None, 'pull_request', '', 'select'),
            (['Cargo.lock'], 'pull_request', '', 'select'),
            (['scripts/ci_integrations.py'], 'pull_request', '', 'select'),
            (['crates/removed/src/lib.rs'], 'pull_request', '', 'select'),
            (['crates/omgui-app/Cargo.toml'], 'pull_request', '', 'select'),
        ]:
            with self.subTest(paths=paths, event=event, mode=mode):
                jobs, plan, selected, _ = scope(paths, self.tests, event, ref, mode)
                self.assertIn('rust', jobs)
                self.assertEqual(plan, 'full')
                self.assertEqual(selected.keys(), self.tests.keys())

    def test_shadow_reports_subset_without_skipping(self):
        _, plan, selected, _ = scope(['docs/themes.md'], self.tests, 'pull_request', '', 'shadow')
        self.assertEqual(plan, 'full')
        self.assertEqual(set(selected), {'omgui-theme:theme_docs'})

    def test_empty_selection_is_not_a_missing_or_invalid_plan(self):
        jobs, plan, _, _ = scope(['crates/omgui-app-node/src/lib.rs'], self.tests, 'pull_request', '', 'select')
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
            entry = self.tests['omgui-theme:theme_docs']
            for inputs in [['./docs/themes.md'], ['docs'], ['docs/missing-input.md'], 'docs/themes.md']:
                registry.write_text(json.dumps([entry | {'inputs': inputs}]), encoding='utf-8')
                with self.subTest(inputs=inputs), self.assertRaises(ValueError):
                    ci.inventory(registry)
            registry.write_text(json.dumps([entry, entry]), encoding='utf-8')
            with self.assertRaisesRegex(ValueError, 'duplicate'):
                ci.inventory(registry)

    def test_behavior_policy_cannot_filter_itself_or_main(self):
        for paths, event, ref in [(['scripts/integration-behaviors.json'], 'pull_request', ''),
                                  (['crates/omgui-harness/src/claude/driver.rs'], 'push', 'refs/heads/main')]:
            _, plan, selected, _ = scope(paths, self.tests, event, ref, 'select')
            self.assertEqual(plan, 'full')
            self.assertEqual(selected.keys(), self.tests.keys())
