import inspect
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from time import monotonic
import unittest


def report(name, status, duration, metrics=()):
    data = dict(id=name, status=status, durationMs=duration, metrics=metrics, inputKey=os.environ['CI_INPUT_KEY'],
                platform=sys.platform, sha=os.environ['GITHUB_SHA'], attempt=int(os.environ['GITHUB_RUN_ATTEMPT']))
    with (Path(os.environ['RUNNER_TEMP']) / 'results.jsonl').open('a', encoding='utf8') as output:
        print(json.dumps(data, allow_nan=False), file=output)


def record(passed):
    data = dict(key=os.environ['CI_INPUT_KEY'], platform=os.environ['RUNNER_OS'].lower(), passed=sorted(passed))
    with (Path(os.environ['RUNNER_TEMP']) / 'passed.jsonl').open('a', encoding='utf8') as output:
        print(json.dumps(data), file=output)


class Results(unittest.TextTestResult):
    def startTest(self, test):
        super().startTest(test)
        self.start = monotonic()
        self.failures_before = len(self.failures) + len(self.errors) + len(self.unexpectedSuccesses)

    def stopTest(self, test):
        super().stopTest(test)
        failures = len(self.failures) + len(self.errors) + len(self.unexpectedSuccesses)
        status = 'failed' if failures > self.failures_before else 'passed'
        if any(t is test for t, _ in self.skipped):
            status = 'skipped'
        report(test.id(), status, (monotonic() - self.start) * 1000)

    def addSuccess(self, test):
        super().addSuccess(test)
        path = Path(inspect.getfile(type(test))).resolve().relative_to(Path.cwd()).as_posix()
        self.passed.add(path)

    def startTestRun(self):
        self.passed = set()


def verify():
    text = sys.stdin.read()
    print(text, end='')
    results = json.loads(text)['results']
    record(r['file'] for r in results if r['status'] == 'passed' and r['executed']
           and r['platform'] == sys.platform and not r['stale'])


def merge(cert, reports):
    passed = {}
    for report in reports:
        passed.setdefault((report['platform'], report['key']), set()).update(report['passed'])
    verified = {}
    for o in cert['obligations']:
        o['ran'] = False
        if not o['selected'] or o['receipt'] and o['receipt'] == o['key']:
            continue
        missing = set(o['expected']) - passed.get((o['platform'], o['key']), set())
        o['ran'] = bool(o['key'] and o['expected'] and o['matrix'] == o['key'] and not missing)
        if missing:
            print(f"Missing evidence: {o['id']}: {', '.join(sorted(missing))}", file=sys.stderr)
        if not o['ran']:
            verified[o['job']] = None
        else:
            verified.setdefault(o['job'], o['key'])
    return {job: key for job, key in verified.items() if key}


def mutants(cert):
    items = cert['inventory']
    claimed = next(i for i in items if i['claim'])
    yield 'claim', cert | {'inventory': [i | {'claim': ''} if i is claimed else i for i in items]}
    obligations = cert['obligations']
    marked = set(cert['marked'])
    reached = next((o for o in obligations if o['node'] in marked), obligations[0])
    yield 'selection', cert | {
        'changed': [*cert['changed'], reached['node']], 'marked': [*marked, reached['node']], 'full': False,
        'obligations': [o | {'selected': False} if o is reached else o for o in obligations],
    }
    selected = next((o for o in obligations if o['selected']), reached)
    yield 'evidence', cert | {'obligations': [o | {'selected': True, 'ran': False, 'receipt': ''} if o is selected else o for o in obligations]}
    full = [o | {'selected': False} if o['platform'] == 'windows' else o for o in obligations if o['selected'] or o['platform'] == 'windows']
    ids = {o['id'] for o in full}
    yield 'windows', cert | {'full': True, 'changed': [], 'marked': [], 'obligations': full,
                             'inventory': [i for i in items if not i['claim'] or i['claim'] in ids]}


def history(root, attempt):
    with (root / 'results.jsonl').open('wb') as output:
        for path in root.glob('coverage-*/results*.jsonl'):
            with path.open('rb') as source:
                for line in source:
                    if json.loads(line)['attempt'] == attempt:
                        output.write(line)


def finish(root):
    cert = json.loads((root / 'coverage-plan' / 'coverage.json').read_bytes())
    reports = (json.loads(line) for path in root.glob('coverage-*/passed.jsonl') for line in path.read_bytes().splitlines())
    verified = merge(cert, reports)
    (root / 'verified.json').write_text(json.dumps(verified), encoding='utf8')
    path = root / 'executed.json'
    path.write_text(json.dumps(cert), encoding='utf8')
    paths = []
    for name, mutant in mutants(cert):
        file = root / f'drop-{name}.json'
        file.write_text(json.dumps(mutant), encoding='utf8')
        paths.append(file)
    subprocess.run(['lean', '--run', '.github/ci/Coverage.lean', path, *paths], check=True)


if __name__ == '__main__':
    match sys.argv[1:]:
        case ['command', name, *cmd]:
            start = monotonic()
            proc = subprocess.run([shutil.which(cmd[0]), *cmd[1:]])
            report(name, 'failed' if proc.returncode else 'passed', (monotonic() - start) * 1000)
            proc.check_returncode()
            record([name.removeprefix('repo.')])
        case ['unittest']:
            suite = unittest.defaultTestLoader.discover('.github/ci')
            result = unittest.TextTestRunner(resultclass=Results).run(suite)
            if not result.wasSuccessful():
                raise SystemExit(1)
            record(result.passed)
        case ['verify']:
            verify()
        case ['tooling']:
            start = monotonic()
            failed = False
            passed = []
            for line in sys.stdin:
                print(line, end='')
                test = json.loads(line)
                report(test['check'], test['status'], test.get('durationMs', 0), test['metrics'])
                failed |= test['status'] == 'failed'
                if test['status'] == 'passed' and test['tests']['passed']:
                    passed.append(test['check'])
            report('repo.tooling', 'failed' if failed or not passed else 'passed', (monotonic() - start) * 1000)
            record(passed)
        case ['history', directory]:
            history(Path(directory), int(os.environ['GITHUB_RUN_ATTEMPT']))
        case ['finish', directory]:
            finish(Path(directory))
        case _:
            raise SystemExit('Expected a runner or finish')
