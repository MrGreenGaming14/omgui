import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest


SCRIPT = Path(__file__).resolve().parents[2] / 'tooling/lint/policy.py'
RECORD = '.github/ci/lint-exceptions.json'


class LintPolicy(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.git('init', '-q', '--template=')
        self.write('tooling/lint/imports.json', '{"typeOnlyAcross":[["renderer","host"]]}')
        self.write('tooling/lint/exempt-paths.json', '{"paths":[]}')
        self.write('desktop/knip.json', '{}')
        self.write(RECORD, '{}')
        self.check({}, '--write')
        self.base = self.commit()

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def git(self, *args):
        return subprocess.check_output(['git', '-c', 'user.name=Policy', '-c', 'user.email=test@example.org',
                                        '-c', 'commit.gpgsign=false', *args], cwd=self.root, text=True).strip()

    def commit(self):
        self.git('add', '--all')
        self.git('commit', '-qm', 'fixture')
        return self.git('rev-parse', 'HEAD')

    def check(self, event, *args, error=None):
        self.write('event.json', json.dumps(event))
        result = subprocess.run([sys.executable, SCRIPT, *args], cwd=self.root, text=True, capture_output=True,
                                env={**os.environ, 'GITHUB_EVENT_PATH': str(self.root / 'event.json')})
        if error:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr)
        else:
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_rewriting_counts_cannot_hide_new_exemptions(self):
        for kind, path, text in [
            ('typeOnlyAcross', 'tooling/lint/imports.json',
             '{"typeOnlyAcross":[["renderer","host"],["host","renderer"]]}'),
            ('comments', 'tooling/lint/exempt-paths.json', '{"paths":["^crates/"]}'),
            ('rust', 'desktop/addon/src/lib.rs', '#![allow(dead_code)]'),
            ('rust', 'crates/a/src/lib.rs', '#[cfg_attr(test, expect(\nunused))]'),
            ('knip', 'desktop/knip.json', '{"workspaces":{".":{"ignoreDependencies":["x"]}}}'),
            ('machete', 'crates/a/Cargo.toml', '[package.metadata.cargo-machete]\nignored=["a"]'),
        ]:
            with self.subTest(kind=kind, path=path):
                file = self.root / path
                original = file.read_text() if file.exists() else None
                self.write(path, text)
                self.check({}, '--write')
                self.check({}, '--base', self.base, error=f'{kind} exceptions increased')
                if original is None:
                    file.unlink()
                else:
                    file.write_text(original)
        self.write('tooling/lint/imports.json', '{"typeOnlyAcross":[]}')
        self.check({}, '--base', self.base, '--write')
        self.check({}, '--base', self.base)
        self.assertEqual(json.loads((self.root / RECORD).read_text())['typeOnlyAcross'], 0)

    def test_policy_change_requires_label_on_pull_request(self):
        self.write('ordinary.ts', 'export {};')
        pr = {'base': {'sha': self.base}, 'head': {'sha': self.commit()}, 'labels': [{'name': 'other'}]}
        event = {'pull_request': pr}
        self.check(event)
        self.write('tooling/lint/imports.ts', 'export const reject = () => false;')
        pr['head']['sha'] = self.commit()
        self.check(event, error='policy-change')
        pr['labels'].append({'name': 'policy-change'})
        self.check(event)
