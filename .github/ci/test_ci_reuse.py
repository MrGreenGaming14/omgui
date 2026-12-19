import json
import os
from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch

import ci_reuse as reuse

LINUX = 'ubuntu-24.04'
WINDOWS = 'windows-latest'
MACOS = 'macos-latest'


class QueueHistory(unittest.TestCase):
    pr = dict(event='pull_request', id=21, status='completed', conclusion='success',
              head_repository={'full_name': 'test/project'}, head_sha='topic')
    group = pr | dict(event='merge_group', id=22, head_sha='merged', head_branch='gh-readonly-queue/main/pr-8')
    plan = dict(lint=True, theme=False, formal=False, go=[], rust={}, desktop=[], jobs={'lint': {'key': 'current'}})

    def history(self, runs, event, verified, conclusion='success'):
        group = event == 'merge_group'
        payload = (dict(merge_group=dict(base_sha='base', head_sha='merged', base_ref='refs/heads/main')) if group
                   else dict(ref='refs/heads/main', before='base', after='merged'))

        def api(path):
            if path.startswith('workflows/ci.yml/runs?'):
                if 'event=pull_request' in path:
                    self.assertIn('head_sha=topic', path)
                if event == 'push':
                    self.assertIn('head_sha=merged', path)
                return dict(workflow_runs=runs)
            source = next(run for run in runs if path.startswith(f"runs/{run['id']}/jobs?"))
            return dict(jobs=[dict(name='lint', head_sha=source['head_sha'], conclusion=conclusion,
                                   steps=[dict(name='Inputs current', conclusion='success')])])

        def download(command, **kwargs):
            self.assertIn('verified-jobs', command)
            (Path(command[-1]) / 'verified.json').write_text(json.dumps(verified))
            return subprocess.CompletedProcess(command, 0)

        with (patch.dict(os.environ, GITHUB_REPOSITORY='test/project', GITHUB_EVENT_NAME=event, GITHUB_SHA='merged'),
              patch.object(reuse, 'api', side_effect=api),
              patch.object(subprocess, 'check_output', side_effect=['merged', 'merged base topic\n']),
              patch.object(subprocess, 'run', side_effect=download)):
            base, receipts = reuse.history(payload)
        self.assertEqual(base, 'base')
        return receipts

    def test_a_timeout_does_not_discard_other_receipts(self):
        def jobs(path):
            if path.startswith('runs/22/'):
                raise subprocess.TimeoutExpired('gh', 15)
            if path.startswith('runs/'):
                return dict(jobs=[])
            return dict(workflow_runs=[self.pr, self.group, self.group | dict(id=23)])

        def download(command, **kwargs):
            (Path(command[-1]) / 'verified.json').write_text('{}')

        group = dict(base_sha='base', head_sha='merged', base_ref='refs/heads/main')
        with (patch.dict(os.environ, GITHUB_REPOSITORY='test/project'),
              patch.object(reuse, 'api', side_effect=jobs),
              patch.object(subprocess, 'check_output', side_effect=['merged', 'merged base topic\n']),
              patch.object(subprocess, 'run', side_effect=download)):
            _, receipts = reuse.history(dict(merge_group=group))
        self.assertEqual([run for run, _, _ in receipts], [21, 23])

    def test_group_bounds_unique_downloads_per_head_and_queue(self):
        runs = [self.pr | dict(id=i) for i in (1, 1, 2, 3)]
        runs.extend(self.group | dict(id=i) for i in (4, 4, 5, 6, 7))
        receipts = self.history(runs, 'merge_group', {})
        self.assertEqual([run for run, _, _ in receipts], [1, 2, 4, 5, 6])

    def test_pr_behind_main_reuses_matching_jobs_without_moving_the_diff_base(self):
        repo = self.pr['head_repository']
        pr = dict(number=4, base={'sha': 'base'}, head=dict(repo=repo, ref='topic', sha='current'))
        previous = self.pr | dict(head_branch='topic', pull_requests=[pr])
        failed = previous | dict(id=20, conclusion='failure', head_sha='older')

        def ancestor(command):
            return subprocess.CompletedProcess(command, int(command[-2] == 'base'))

        def receipt(run):
            return run['id'], {'lint': ['Inputs current']}, {'lint': 'current'}

        with (patch.dict(os.environ, GITHUB_REPOSITORY=repo['full_name'], GITHUB_EVENT_NAME='pull_request'),
              patch.object(reuse, 'api', return_value=dict(workflow_runs=[previous, failed])),
              patch.object(reuse, 'receipt', side_effect=receipt),
              patch.object(subprocess, 'run', side_effect=ancestor)):
            base, receipts = reuse.history(dict(pull_request=pr))
        self.assertEqual(base, 'base')
        self.assertEqual([run for run, _, _ in receipts], [21, 20])
        self.assertFalse(reuse.schedule(self.plan, receipts)[0]['lint'])

    def test_group_reuses_a_pr_head_or_prior_queue_job_only_for_matching_inputs(self):
        for run in (self.pr, self.group):
            receipts = self.history([run], 'merge_group', {'lint': 'current'})
            self.assertFalse(reuse.schedule(self.plan, receipts)[0]['lint'])
            changed = self.plan | dict(jobs={'lint': {'key': 'changed'}})
            self.assertTrue(reuse.schedule(changed, receipts)[0]['lint'])

    def test_failed_job_fork_and_incomplete_runs_never_supply_evidence(self):
        for change in (dict(head_repository={'full_name': 'fork/project'}), dict(status='in_progress'), dict(head_sha='other')):
            self.assertEqual(self.history([self.pr | change], 'merge_group', {'lint': 'current'}), [])
        receipts = self.history([self.pr], 'merge_group', {'lint': 'current'}, 'failure')
        self.assertTrue(reuse.schedule(self.plan, receipts)[0]['lint'])

    def test_main_reuses_only_an_exact_successful_queue_run_including_its_pr_receipts(self):
        verified = dict(queue_base='base', queue_receipts=[], lint='current')
        receipts = self.history([self.group], 'push', verified)
        self.assertFalse(reuse.schedule(self.plan, receipts)[0]['lint'])
        inherited = self.history([self.pr], 'merge_group', {'lint': 'current'})
        receipts = self.history([self.group], 'push', dict(queue_base='base', queue_receipts=inherited))
        self.assertFalse(reuse.schedule(self.plan, receipts)[0]['lint'])
        for change in (dict(head_sha='other'), dict(conclusion='failure'), dict(head_repository={'full_name': 'fork'})):
            self.assertEqual(self.history([self.group | change], 'push', verified), [])
        self.assertEqual(self.history([self.group], 'push', verified | dict(queue_base='other')), [])

    def test_direct_push_and_dispatch_have_no_queue_evidence(self):
        self.assertEqual(self.history([], 'push', {}), [])
        self.assertEqual(self.history([self.group], 'workflow_dispatch', {}), [])


class JobReuse(unittest.TestCase):
    def test_success_on_a_different_pr_or_base_is_not_evidence(self):
        repo = 'test/project'
        pr = dict(number=4, base={'sha': 'base'}, head={'sha': 'current', 'ref': 'topic'})
        run = dict(event='pull_request', conclusion='failure', head_repository={'full_name': repo},
                   head_sha='previous', head_branch='topic', pull_requests=[pr])
        self.assertTrue(reuse.same_pr(run, pr, repo))
        for change in [dict(number=7), dict(base={'sha': 'moved'})]:
            self.assertFalse(reuse.same_pr(run, pr | change, repo))
        for change in [dict(event='push'), dict(head_branch='other'), dict(head_repository={'full_name': 'fork'}),
                       dict(conclusion='success', display_title='Metadata only #4'),
                       dict(conclusion='cancelled'), dict(pull_requests=[])]:
            self.assertFalse(reuse.same_pr(run | change, pr, repo))

    def test_pr_receipts_must_match_both_the_group_inputs_and_verified_key(self):
        plan = dict(lint=True, theme=False, formal=False, go=[], rust={}, desktop=[], jobs={'lint': {'key': 'group'}})
        for step, verified in [('pr', 'pr'), ('pr', 'group'), ('group', 'pr'), ('group', 'group')]:
            receipt = (1, {'lint': ['Inputs ' + step]}, {'lint': verified})
            outputs, _ = reuse.schedule(plan, [receipt])
            self.assertEqual(outputs['lint'], (step, verified) != ('group', 'group'))

    def test_changed_desktop_plan_can_only_source_addons_from_verified_desktop_runs(self):
        row = dict(os=LINUX, platform='linux', addon=True)
        plan = dict(lint=False, theme=False, formal=False, go=[], rust={}, desktop=[row],
                    jobs={'desktop:linux': {'key': 'new'}})
        passed = {f'Desktop ({LINUX})': ['Inputs old']}
        verified = {'desktop:linux': 'old'}
        outputs, _ = reuse.schedule(plan, [(1, passed, verified), (2, {}, verified), (3, passed, {})])
        self.assertEqual(outputs['desktop'], [row | {'key': 'new'}])
        self.assertEqual(outputs['addon_sources'], {'linux': [1]})

    def test_reuses_only_the_os_and_stage_with_matching_evidence(self):
        linux_rust = dict(packages='all', netd=True, stub=True, omp=True)
        windows_rust = dict(packages=['omgui-mcp'], netd=False, stub=False, omp=True)
        linux_desktop = dict(os=LINUX, platform='linux', typecheck=True, units=True,
                             unit_files=['desktop/features/example/check.test.ts'], bundle=True,
                             addon=False, check_addon=False, native='none', smoke=False, runtime_files=[])
        windows_desktop = linux_desktop | dict(os=WINDOWS, platform='windows')
        macos_desktop = linux_desktop | dict(os=MACOS, platform='macos')
        keys = {
            'formal': 'formal-key',
            'lint': 'lint-key', f'go:{LINUX}': 'go-linux', f'go:{WINDOWS}': 'go-windows',
            f'rust:{LINUX}': 'rust-linux', f'rust:{WINDOWS}': 'rust-windows',
            'desktop:linux': 'desktop-linux', 'desktop:windows': 'desktop-windows',
            f'go:{MACOS}': 'go-macos', f'rust:{MACOS}': 'rust-macos', 'desktop:macos': 'desktop-macos',
        }
        plan = dict(full=False, reasons=[], lint=True, theme=False, formal=True, go=[LINUX, WINDOWS, MACOS],
                    rust={LINUX: linux_rust, WINDOWS: windows_rust, MACOS: linux_rust},
                    desktop=[linux_desktop, windows_desktop, macos_desktop],
                    jobs={name: {'key': key} for name, key in keys.items()})
        active = plan | dict(go=[LINUX, WINDOWS], rust={LINUX: linux_rust, WINDOWS: windows_rust},
                             desktop=[linux_desktop, windows_desktop])
        scheduled, decisions = reuse.schedule(active, [])
        self.assertNotIn('mutation_key', scheduled)
        self.assertIsNone(scheduled['macos'])
        self.assertEqual(scheduled['go_os'], [LINUX, WINDOWS])
        self.assertEqual(scheduled['rust_os'], [LINUX, WINDOWS])
        self.assertEqual([row['os'] for row in scheduled['desktop']], [LINUX, WINDOWS])
        self.assertFalse(any(MACOS in job for job, _, _, _ in decisions))
        linux = f'backend / Rust backend ({LINUX}) / '
        windows = f'backend / Rust backend ({WINDOWS}) / '
        receipt = {
            'formal': ['Inputs formal-key'],
            linux + 'Compile': ['Inputs rust-linux'],
            linux + 'Clippy': ['Inputs rust-linux'],
            linux + 'Unit and binary tests': ['Inputs rust-linux'],
            linux + 'Integration tests': ['Inputs rust-windows'],
            windows + 'Compile': ['Inputs rust-windows'],
            windows + 'Clippy': ['Inputs rust-windows'],
            windows + 'Unit and binary tests': ['Inputs rust-windows'],
            windows + 'Integration tests': ['Inputs rust-windows'],
            f'Desktop ({LINUX})': ['Inputs stale'],
            f'Desktop ({WINDOWS})': ['Inputs desktop-windows'],
            f'backend / Go ({LINUX})': ['Inputs go-linux'],
            f'backend / Go ({WINDOWS})': ['Inputs go-linux'],
            f'macOS ({MACOS})': ['Inputs go-macos', 'Inputs rust-macos', 'Inputs desktop-macos'],
        }
        older = {linux + 'Compile': ['Inputs rust-windows'], linux + 'Integration tests': []}
        verified = {'formal': 'formal-key', f'rust:{LINUX}:units': 'rust-linux', f'rust:{WINDOWS}:units': 'rust-windows',
                    f'rust:{LINUX}:clippy': 'rust-linux', f'rust:{WINDOWS}:clippy': 'rust-windows',
                    f'rust:{WINDOWS}:integrations': 'rust-windows', 'desktop:windows': 'desktop-windows',
                    f'rust:{MACOS}:units': 'rust-macos', f'rust:{MACOS}:integrations': 'rust-macos',
                    'desktop:macos': 'desktop-macos', f'go:{MACOS}': 'go-macos', f'go:{LINUX}': 'go-linux'}
        outputs, _ = reuse.schedule(plan, [(7, receipt, verified), (6, older, {})])
        self.assertEqual(outputs['rust_os'], [LINUX])
        self.assertEqual(outputs['rust_done'], [f'units:{LINUX}', f'clippy:{LINUX}'])
        self.assertEqual(outputs['rust_sources'], {LINUX: [7]})
        self.assertEqual(outputs['go_os'], [WINDOWS])
        self.assertEqual(outputs['desktop'], [linux_desktop | {'key': 'desktop-linux'}])
        self.assertIsNone(outputs['macos'])
        self.assertTrue(outputs['lint'])
        self.assertFalse(outputs['theme'])
        partial = verified | {f'go:{MACOS}': 'stale'}
        partial_out, _ = reuse.schedule(plan, [(7, receipt, partial)])
        self.assertEqual(partial_out['macos'], {
            'os': MACOS, 'go': True, 'go_key': 'go-macos',
            'rust': False, 'rust_key': '', 'rust_plan': None, 'rust_done': [], 'desktop': None,
        })
        cold, _ = reuse.schedule(plan, [(7, receipt, {})])
        self.assertFalse(outputs['formal'])
        self.assertTrue(cold['formal'])
        self.assertEqual(cold['formal_key'], 'formal-key')
        self.assertEqual(cold['rust_os'], [LINUX, WINDOWS])
        self.assertEqual(cold['rust_plan'], plan['rust'])
        self.assertEqual(cold['go_os'], [LINUX, WINDOWS])
        self.assertEqual([row['os'] for row in cold['desktop']], [LINUX, WINDOWS])
        self.assertEqual(cold['macos'], {
            'os': MACOS, 'go': True, 'go_key': 'go-macos',
            'rust': True, 'rust_key': 'rust-macos', 'rust_plan': linux_rust, 'rust_done': [],
            'desktop': macos_desktop | {'key': 'desktop-macos'},
        })
        self.assertEqual(cold['rust_done'], [])
        no_clippy = {job: steps for job, steps in receipt.items() if not job.endswith('Clippy')}
        self.assertEqual(reuse.schedule(plan, [(7, no_clippy, {})])[0]['rust_done'], [])

    def test_a_platform_absent_from_the_plan_does_not_get_a_fallback_rust_job(self):
        entry = dict(packages=['omgui-net'], netd=True, stub=False, omp=False)
        plan = dict(lint=False, theme=False, formal=False, go=[], rust={LINUX: entry}, desktop=[],
                    jobs={f'rust:{LINUX}': {'key': 'rust-linux'}})
        outputs, _ = reuse.schedule(plan, [])
        self.assertEqual(outputs['rust_os'], [LINUX])
        self.assertEqual(outputs['rust_key'], {LINUX: 'rust-linux'})
        self.assertEqual(outputs['go_os'], [])
        self.assertEqual(outputs['desktop'], [])
        self.assertIsNone(outputs['macos'])

    def test_failed_clippy_prevents_rust_reuse_even_when_tests_pass(self):
        entry = dict(packages=['omgui-net'], netd=True, stub=False, omp=False)
        plan = dict(lint=False, theme=False, formal=False, go=[], rust={LINUX: entry, WINDOWS: entry}, desktop=[],
                    jobs={f'rust:{LINUX}': {'key': 'rust-linux'}, f'rust:{WINDOWS}': {'key': 'rust-windows'}})
        linux = f'backend / Rust backend ({LINUX}) / '
        windows = f'backend / Rust backend ({WINDOWS}) / '
        receipt = {
            linux + 'Compile': ['Inputs rust-linux'],
            linux + 'Unit and binary tests': ['Inputs rust-linux'],
            linux + 'Integration tests': ['Inputs rust-linux'],
            windows + 'Compile': ['Inputs rust-windows'],
            windows + 'Clippy': ['Inputs rust-windows'],
            windows + 'Unit and binary tests': ['Inputs rust-windows'],
        }
        verified = {
            f'rust:{LINUX}:units': 'rust-linux',
            f'rust:{LINUX}:clippy': 'rust-linux',
            f'rust:{WINDOWS}:clippy': 'rust-windows',
            f'rust:{LINUX}:integrations': 'rust-linux',
            f'rust:{WINDOWS}:units': 'rust-windows',
        }
        outputs, decisions = reuse.schedule(plan, [(11, receipt, verified)])
        self.assertEqual(outputs['rust_os'], [LINUX, WINDOWS])
        self.assertEqual(outputs['rust_done'], [
            f'units:{LINUX}', f'integrations:{LINUX}',
            f'units:{WINDOWS}', f'clippy:{WINDOWS}',
        ])
        self.assertEqual(outputs['rust_sources'], {LINUX: [11], WINDOWS: [11]})
        reused = {job: run for job, run, _, _ in decisions if run is not None}
        self.assertNotIn(linux + 'Clippy', reused)
        self.assertEqual(reused[windows + 'Clippy'], 11)
        stale_clippy = receipt | {linux + 'Clippy': ['Inputs stale']}
        stale_out, _ = reuse.schedule(plan, [(11, stale_clippy, verified)])
        self.assertEqual(stale_out['rust_os'], [LINUX, WINDOWS])
        self.assertNotIn(f'clippy:{LINUX}', stale_out['rust_done'])
        all_done = receipt | {linux + 'Clippy': ['Inputs rust-linux']}
        all_out, _ = reuse.schedule(plan, [(11, all_done, verified)])
        self.assertEqual(all_out['rust_os'], [WINDOWS])
