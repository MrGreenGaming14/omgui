import io
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from ci_backend import passed_binaries
from evidence import Results, complete, flake_keys, history, merge, tooling


class ExecutionEvidence(unittest.TestCase):
    def test_partial_measurements_never_grant_coverage_or_leak_into_reruns(self):
        metric = dict(name='liveP95', unit='ms', value=205, budget=dict(lt=200))
        base = dict(platform=sys.platform, stale=False, executed=True, durationMs=321, tier='runtime')
        results = [base | dict(id='first', file='a', status='passed', metrics=[]),
                   base | dict(id='second', file='b', status='failed', metrics=[metric])]
        with TemporaryDirectory() as directory:
            root = Path(directory)
            env = dict(RUNNER_TEMP=directory, CI_INPUT_KEY='inputs', GITHUB_SHA='sha', RUNNER_OS='Linux')
            subprocess.run([sys.executable, Path(__file__).with_name('evidence.py'), 'verify'], check=True,
                           input=json.dumps(dict(results=results)), text=True, env={**os.environ, **env}, stdout=subprocess.PIPE)
            self.assertEqual(json.loads((root / 'passed.jsonl').read_bytes())['passed'], ['a'])
            desktop = root / 'coverage-desktop-linux'
            desktop.mkdir()
            for attempt, result in enumerate(results, 1):
                (desktop / f"results-{result['id']}.jsonl").write_text(json.dumps(result | dict(attempt=attempt)) + '\n')
            (desktop / 'results-partial.jsonl').write_bytes(b'{"attempt":2,\nnull\n')
            history(root, 2)
            row = json.loads((root / 'results.jsonl').read_bytes())
            self.assertTrue(row.pop('inputKey'))
            self.assertEqual(row, results[1] | dict(attempt=2))

    def test_history_reserializes_complete_rows_after_bad_lines_without_joining_files(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            job = root / 'coverage-lint'
            job.mkdir()
            for number in range(2):
                row = dict(attempt=1, id='repo.tooling', inputKey=f'plan-{number}')
                (job / f'results-{number}.jsonl').write_bytes(b'{"attempt":\n' + json.dumps(row).encode())
            history(root, 1)
            rows = [json.loads(line) for line in (root / 'results.jsonl').read_bytes().splitlines()]
            self.assertEqual(len(rows), 2)
            self.assertEqual(rows[0]['inputKey'], rows[1]['inputKey'])

    def test_failed_clippy_and_doctests_share_rust_history_inputs(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            for scope in ('clippy', 'doctests', 'rust'):
                job = root / f'coverage-{scope}-ubuntu-24.04'
                job.mkdir()
                row = dict(attempt=1, id=scope, status='failed', inputKey=scope)
                (job / 'results.jsonl').write_text(json.dumps(row))
            history(root, 1)
            inputs = {row['id']: row['inputKey'] for row in map(json.loads, (root / 'results.jsonl').read_text().splitlines())}
            self.assertEqual(inputs['clippy'], inputs['rust'])
            self.assertEqual(inputs['doctests'], inputs['rust'])

    def test_flake_inputs_ignore_unrelated_edits_but_include_the_check_and_runner(self):
        tree = b'object\ttooling/test.ts\0'
        keys = flake_keys(tree)
        self.assertEqual(keys, flake_keys(tree + b'object\tREADME.md\0'))
        self.assertEqual(keys, flake_keys(tree + b'object\t.agents/skills/verify/SKILL.md\0'))
        self.assertNotEqual(keys['lint'], flake_keys(tree + b'object\ttooling/skills/foo.md\0')['lint'])
        go = flake_keys(tree + b'object\tnetd/go.mod\0')
        for scope in ('desktop', 'tooling'):
            self.assertNotEqual(keys[scope], go[scope])
        for path, scope in [(b'desktop/app/main.ts', 'desktop'), (b'crates/pkg/lib.rs', 'rust')]:
            changed = flake_keys(tree + b'object\t' + path + b'\0')
            self.assertEqual(keys['tooling'], changed['tooling'])
            self.assertNotEqual(keys[scope], changed[scope])
            self.assertNotEqual(keys['lint'], changed['lint'])
        updated = flake_keys(b'other\ttooling/test.ts\0')
        for scope in keys:
            self.assertNotEqual(keys[scope], updated[scope])

    def test_tooling_crash_retains_completed_results_without_a_success_receipt(self):
        counts = dict(total=1, passed=1, failed=0, skipped=0, todo=0, cancelled=0)
        row = dict(check='first', status='passed', tests=counts, metrics=[])
        with TemporaryDirectory() as directory, patch.dict(os.environ, RUNNER_TEMP=directory, CI_INPUT_KEY='key',
                                                         GITHUB_SHA='sha', GITHUB_RUN_ATTEMPT='1'):
            with self.assertRaises(SystemExit):
                tooling([sys.executable, '-c', f'print({json.dumps(row)!r}); raise SystemExit(2)'])
            results = (Path(directory) / 'results.jsonl').read_bytes().splitlines()
            self.assertEqual([(r['id'], r['status']) for r in map(json.loads, results)],
                             [('first', 'passed'), ('repo.tooling', 'failed')])
            self.assertFalse((Path(directory) / 'passed.jsonl').exists())

    def test_failure_inside_subtest_fails_enclosing_history_entry(self):
        class Example(unittest.TestCase):
            def runTest(self):
                with self.subTest(value=1):
                    self.fail('failed subtest')

        with TemporaryDirectory() as directory, patch.dict(os.environ, RUNNER_TEMP=directory, CI_INPUT_KEY='key',
                                                         GITHUB_SHA='sha', GITHUB_RUN_ATTEMPT='3'):
            unittest.TextTestRunner(stream=io.StringIO(), resultclass=Results).run(Example())
            row = json.loads((Path(directory) / 'results.jsonl').read_bytes())
            self.assertEqual(row['status'], 'failed')
            self.assertEqual(row['attempt'], 3)

    def test_rust_library_and_binary_have_separate_histories(self):
        suite = dict(type='suite', event='ok', passed=1, filtered_out=0, exec_time=0.5)
        events = [json.dumps(suite | dict(nextest=dict(crate='pkg', kind=kind, test_binary='pkg'))) for kind in ['lib', 'bin']]
        observed = []
        list(passed_binaries(events, 'unit', lambda name, *_: observed.append(name)))
        self.assertEqual(len(set(observed)), 2)

    def test_node_evidence_requires_every_case_to_pass(self):
        counts = dict(total=1, passed=1, failed=0, skipped=0, todo=0, cancelled=0)
        result = dict(status='passed', tests=counts)
        self.assertTrue(complete(result))
        for field in ('skipped', 'todo', 'failed', 'cancelled'):
            with self.subTest(field=field):
                self.assertFalse(complete(result | dict(tests=counts | {field: 99, 'total': 100})))
                self.assertFalse(complete(result | dict(tests=counts | {field: 1})))
        self.assertFalse(complete(result | dict(tests=counts | dict(total=2))))
        self.assertFalse(complete(result | dict(tests=counts | dict(total=0, passed=0))))
        self.assertFalse(complete(result | dict(status='failed')))

    def test_one_missing_file_prevents_reuse_of_whole_job(self):
        job = dict(id='unit', job='desktop:linux', selected=True, key='current', receipt='', matrix='current', platform='linux')
        a = job | dict(expected=['a.test.ts'])
        b = job | dict(expected=['b.test.ts'])
        cert = dict(obligations=[a, b])
        reports = [dict(platform='linux', key='current', passed=['a.test.ts']),
                   dict(platform='windows', key='current', passed=['b.test.ts']),
                   dict(platform='linux', key='old', passed=['b.test.ts'])]
        self.assertEqual(merge(cert, reports), {})
        self.assertTrue(a['ran'])
        self.assertFalse(b['ran'])
        reports.append(dict(platform='linux', key='current', passed=['b.test.ts']))
        self.assertEqual(merge(cert, reports), {'desktop:linux': 'current'})
        b['matrix'] = ''
        self.assertEqual(merge(cert, reports), {})
        self.assertFalse(b['ran'])

    def test_nextest_requires_complete_passes_from_the_correct_binary_kind(self):
        suite = dict(type='suite', event='ok', passed=1, filtered_out=0,
                     nextest=dict(crate='pkg', kind='test', test_binary='integration'))
        events = [json.dumps(suite | change) for change in [
            dict(event='started'), dict(event='failed'), dict(filtered_out=1), dict(passed=0),
            dict(nextest=dict(crate='pkg', kind='lib', test_binary='pkg')), {},
        ]]
        self.assertEqual(list(passed_binaries(events, 'integration')), ['cargo:pkg:integrations:integration'])
        self.assertEqual(list(passed_binaries(events, 'unit')), ['cargo:pkg:units:pkg'])
