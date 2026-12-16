import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

from ci_backend import passed_binaries
from evidence import merge


class ExecutionEvidence(unittest.TestCase):
    def test_history_keeps_failed_measurements_without_granting_coverage(self):
        metric = dict(name='liveP95', unit='ms', value=205, budget=dict(lt=200))
        base = dict(platform=sys.platform, stale=False, executed=True, durationMs=321)
        results = [base | dict(id='first', file='a', status='passed', metrics=[]),
                   base | dict(id='second', file='b', status='failed', metrics=[metric])]
        with TemporaryDirectory() as directory:
            root = Path(directory)
            env = dict(RUNNER_TEMP=directory, CI_INPUT_KEY='inputs', GITHUB_SHA='sha', RUNNER_OS='Linux')
            subprocess.run([sys.executable, Path(__file__).with_name('evidence.py'), 'verify'], check=True,
                           input=json.dumps(dict(results=results)), text=True, env={**os.environ, **env}, stdout=subprocess.PIPE)
            self.assertEqual(json.loads((root / 'passed.jsonl').read_bytes())['passed'], ['a'])
            rows = [json.loads(line) for line in (root / 'results.jsonl').read_bytes().splitlines()]
            self.assertEqual(rows[1], dict(id='second', status='failed', durationMs=321, platform=sys.platform,
                                           inputKey='inputs', sha='sha', metrics=[metric]))
            self.assertEqual(rows[0]['status'], 'passed')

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
