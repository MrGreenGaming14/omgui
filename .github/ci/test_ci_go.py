from contextlib import redirect_stderr
from io import StringIO
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from ci_go import run


class MutationTests(unittest.TestCase):
    def test_package_panic_is_a_kill_but_compile_failure_is_not(self):
        with TemporaryDirectory() as directory, redirect_stderr(StringIO()):
            root = Path(directory).resolve()
            (root / 'go.mod').write_text('module example.test/mutant\n\ngo 1.23\n')
            (root / 'flag_test.go').write_text('package flag\nimport "testing"\nfunc TestFlag(t *testing.T) {}\n')
            source = root / 'flag.go'
            source.write_text('package flag\nfunc init() { panic("mutant") }\n')
            self.assertEqual(run(root, source), 'killed')
            source.write_text('package flag\nfunc init() { missing() }\n')
            self.assertEqual(run(root, source), 'unviable')
