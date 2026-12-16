import json
from pathlib import Path
import runpy
import unittest

import ci_reuse as reuse


class JobReuse(unittest.TestCase):
    classify = staticmethod(runpy.run_path(str(Path(__file__).with_name('ci-scope.py')))['classify'])
    scenario = 'desktop/features/example/verify/check.runtime.mjs'
    rows = [dict(platform='linux', os=reuse.OS[0], runtime_files=[scenario], native='full'),
            dict(platform='windows', os=reuse.OS[1], runtime_files=[], native='full'),
            dict(platform='macos', os=reuse.OS[2], runtime_files=[], native='full')]

    def keys(self, files, plan='full', edges=()):
        graph = dict(checks=[dict(file=self.scenario, tier='runtime')], edges=edges)
        tree = b''.join(f'100644 blob {value}\t{path}\0'.encode() for path, value in sorted(files.items()))
        tests = {'fixture': {'inputs': ['desktop/fixtures/']}}
        return reuse.fingerprints(tree, self.classify, tests, graph, self.rows, plan, True)

    def test_an_electron_fix_does_not_rebuild_other_platforms_or_the_backend(self):
        old = self.keys({self.scenario: 'a'})
        updated = self.keys({self.scenario: 'b'})
        self.assertEqual({key for key in old if old[key] != updated[key]}, {'linux', 'lint'})
        self.assertNotEqual(self.keys({self.scenario: 'b'}, edges=[(self.scenario, 'shared')])['windows'], old['windows'])

    def test_rust_invalidation_includes_plan_build_helpers_external_fixtures_and_workflow(self):
        empty = self.keys({})
        for path in ['.github/workflows/ci-rust-backend.yml', 'Cargo.lock', 'netd/cmd/new.go',
                     'desktop/fixtures/input.json', 'crates/sample/src/lib.rs']:
            with self.subTest(path=path):
                self.assertNotEqual(self.keys({path: 'blob'})['rust'], empty['rust'])
        self.assertNotEqual(self.keys({}, 'subset')['rust'], empty['rust'])
        self.assertEqual(self.keys({'crates/sample/src/lib.rs': 'blob'})['go'], empty['go'])

    def test_success_on_a_different_pr_or_base_is_not_evidence(self):
        repo = 'test/project'
        pr = dict(number=4, base={'sha': 'base'}, head={'sha': 'current', 'ref': 'topic'})
        run = dict(event='pull_request', conclusion='failure', head_repository={'full_name': repo},
                   head_sha='previous', head_branch='topic', pull_requests=[pr])
        self.assertTrue(reuse.same_pr(run, pr, repo))
        for change in [dict(number=7), dict(base={'sha': 'moved'})]:
            self.assertFalse(reuse.same_pr(run, pr | change, repo))
        for change in [dict(event='push'), dict(head_branch='other'), dict(head_repository={'full_name': 'fork'}),
                       dict(conclusion='cancelled'), dict(pull_requests=[])]:
            self.assertFalse(reuse.same_pr(run | change, pr, repo))

    def test_keep_failed_or_unproven_stages_without_replaying_matching_successes(self):
        keys = self.keys({})
        plan = dict(inputs=json.dumps(keys), desktop=json.dumps(self.rows), rust='true', rust_plan='full',
                    theme='false', go='true')
        linux = 'backend / Rust backend (ubuntu-24.04) / '
        windows = 'backend / Rust backend (windows-latest) / '
        macos = 'backend / Rust backend (macos-latest) / '
        receipt = {
            linux + 'Compile': ['Inputs ' + keys['rust']], linux + 'Unit and binary tests': [],
            windows + 'Compile': ['Inputs ' + keys['rust']], windows + 'Unit and binary tests': [],
            windows + 'Integration tests': [], 'Desktop (ubuntu-24.04)': ['Inputs stale'],
            'Desktop (windows-latest)': ['Inputs ' + keys['windows']],
            'backend / Go (ubuntu-24.04)': ['Inputs ' + keys['go']],
            macos + 'Compile': ['Inputs ' + keys['rust']], macos + 'Unit and binary tests': [],
            macos + 'Integration tests': [], 'Desktop (macos-latest)': ['Inputs ' + keys['macos']],
            'backend / Go (macos-latest)': ['Inputs ' + keys['go']],
        }
        outputs, _ = reuse.schedule(plan, [(7, receipt), (6, {linux + 'Integration tests': []})])
        self.assertEqual(json.loads(outputs['rust_os']), [reuse.OS[0]])
        self.assertEqual(json.loads(outputs['rust_done']), ['units:ubuntu-24.04'])
        self.assertEqual(json.loads(outputs['rust_sources']), {reuse.OS[0]: [7]})
        self.assertEqual(json.loads(outputs['go_os']), [reuse.OS[1]])
        self.assertEqual([row['os'] for row in json.loads(outputs['desktop'])], [reuse.OS[0]])
        self.assertEqual(outputs['lint'], 'true')
        cold, _ = reuse.schedule(plan, [])
        self.assertEqual(json.loads(cold['rust_os']), list(reuse.OS))
        self.assertEqual(json.loads(cold['rust_done']), [])
        self.assertEqual([row['os'] for row in json.loads(cold['desktop'])], list(reuse.OS))
