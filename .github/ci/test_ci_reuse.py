import unittest

import ci_reuse as reuse

LINUX = 'ubuntu-24.04'
WINDOWS = 'windows-latest'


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
                       dict(conclusion='cancelled'), dict(pull_requests=[])]:
            self.assertFalse(reuse.same_pr(run | change, pr, repo))

    def test_reuses_only_the_os_and_stage_with_matching_evidence(self):
        linux_rust = dict(packages='all', netd=True, stub=True, omp=True)
        windows_rust = dict(packages=['omgui-mcp'], netd=False, stub=False, omp=True)
        linux_desktop = dict(os=LINUX, platform='linux', typecheck=True, units=True,
                             unit_files=['desktop/features/example/check.test.ts'], bundle=True,
                             addon=False, check_addon=False, native='none', smoke=False, runtime_files=[])
        windows_desktop = linux_desktop | dict(os=WINDOWS, platform='windows')
        keys = {
            'lint': 'lint-key', f'go:{LINUX}': 'go-linux', f'go:{WINDOWS}': 'go-windows',
            f'rust:{LINUX}': 'rust-linux', f'rust:{WINDOWS}': 'rust-windows',
            'desktop:linux': 'desktop-linux', 'desktop:windows': 'desktop-windows',
        }
        plan = dict(full=False, reasons=[], lint=True, theme=False, go=[LINUX, WINDOWS],
                    rust={LINUX: linux_rust, WINDOWS: windows_rust}, desktop=[linux_desktop, windows_desktop],
                    jobs={name: {'key': key} for name, key in keys.items()})
        linux = f'backend / Rust backend ({LINUX}) / '
        windows = f'backend / Rust backend ({WINDOWS}) / '
        receipt = {
            linux + 'Compile': ['Inputs rust-linux'],
            linux + 'Unit and binary tests': ['Inputs rust-linux'],
            linux + 'Integration tests': ['Inputs rust-windows'],
            windows + 'Compile': ['Inputs rust-windows'],
            windows + 'Unit and binary tests': ['Inputs rust-windows'],
            windows + 'Integration tests': ['Inputs rust-windows'],
            f'Desktop ({LINUX})': ['Inputs stale'],
            f'Desktop ({WINDOWS})': ['Inputs desktop-windows'],
            f'backend / Go ({LINUX})': ['Inputs go-linux'],
            f'backend / Go ({WINDOWS})': ['Inputs go-linux'],
        }
        older = {linux + 'Compile': ['Inputs rust-windows'], linux + 'Integration tests': []}
        verified = {f'rust:{LINUX}:units': 'rust-linux', f'rust:{WINDOWS}:units': 'rust-windows',
                    f'rust:{WINDOWS}:integrations': 'rust-windows', 'desktop:windows': 'desktop-windows',
                    f'go:{LINUX}': 'go-linux'}
        outputs, _ = reuse.schedule(plan, [(7, receipt, verified), (6, older, {})])
        self.assertEqual(outputs['rust_os'], [LINUX])
        self.assertEqual(outputs['rust_done'], [f'units:{LINUX}'])
        self.assertEqual(outputs['rust_sources'], {LINUX: [7]})
        self.assertEqual(outputs['go_os'], [WINDOWS])
        self.assertEqual(outputs['desktop'], [linux_desktop | {'key': 'desktop-linux'}])
        self.assertTrue(outputs['lint'])
        self.assertFalse(outputs['theme'])
        cold, _ = reuse.schedule(plan, [(7, receipt, {})])
        self.assertEqual(cold['rust_os'], [LINUX, WINDOWS])
        self.assertEqual(cold['rust_plan'], {LINUX: linux_rust, WINDOWS: windows_rust})
        self.assertEqual(cold['rust_done'], [])

    def test_a_platform_absent_from_the_plan_does_not_get_a_fallback_rust_job(self):
        entry = dict(packages=['omgui-net'], netd=True, stub=False, omp=False)
        plan = dict(lint=False, theme=False, go=[], rust={LINUX: entry}, desktop=[],
                    jobs={f'rust:{LINUX}': {'key': 'rust-linux'}})
        outputs, _ = reuse.schedule(plan, [])
        self.assertEqual(outputs['rust_os'], [LINUX])
        self.assertEqual(outputs['rust_key'], {LINUX: 'rust-linux'})
        self.assertEqual(outputs['go_os'], [])
        self.assertEqual(outputs['desktop'], [])
