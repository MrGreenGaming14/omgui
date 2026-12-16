import json
import unittest

from ci_backend import passed_binaries
from evidence import complete, merge


class ExecutionEvidence(unittest.TestCase):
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
