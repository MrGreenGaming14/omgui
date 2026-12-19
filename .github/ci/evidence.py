from hashlib import sha256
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
    if data['attempt'] < 1:
        raise ValueError('Expected a positive workflow attempt')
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


def complete(result):
    counts = result.get('tests')
    return (result['status'] == 'passed' and counts is not None
            and counts['total'] == counts['passed'] > 0
            and all(counts[key] == 0 for key in ('failed', 'skipped', 'todo', 'cancelled')))


def verify():
    text = sys.stdin.read()
    print(text, end='')
    results = json.loads(text)['results']
    record(r['file'] for r in results if r['status'] == 'passed' and r['executed']
           and r['platform'] == sys.platform and not r['stale']
           and (r['tier'] not in ('unit', 'native') or complete(r)))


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


def flake_keys(tree):
    hashes = {scope: sha256(scope.encode()) for scope in ('lint', 'tooling', 'desktop', 'rust')}
    for entry in tree.split(b'\0'):
        if not entry:
            continue
        path = entry.split(b'\t', 1)[1]
        if path in (b'README.md', b'AGENTS.md') or path.startswith(b'.agents/skills/') and path.endswith(b'.md'):
            continue
        common = path.startswith((b'tooling/', b'.github/', b'.cargo/', b'.config/', b'desktop/package',
                                  b'desktop/tsconfig')) or path == b'netd/go.mod' or b'/' not in path
        for scope, digest in hashes.items():
            if (common or scope == 'lint' or
                    scope == 'desktop' and path.startswith((b'desktop/', b'crates/')) or
                    scope == 'rust' and path.startswith((b'crates/', b'desktop/addon/', b'netd/'))):
                digest.update(entry)
                digest.update(b'\0')
    return {scope: digest.hexdigest() for scope, digest in hashes.items()}


def history(root, attempt):
    keys = flake_keys(subprocess.check_output(['git', 'ls-tree', '-rz', '--full-tree', 'HEAD']))
    root.mkdir(parents=True, exist_ok=True)
    with (root / 'results.jsonl').open('w', encoding='utf8') as output:
        for path in root.glob('coverage-*/results*.jsonl'):
            job = path.parent.name.removeprefix('coverage-').split('-')[0]
            with path.open('rb') as source:
                for number, line in enumerate(source, 1):
                    try:
                        row = json.loads(line)
                    except (ValueError, UnicodeError, RecursionError):
                        print(f'Invalid result at {path}:{number}', file=sys.stderr)
                        continue
                    if not isinstance(row, dict) or row.get('attempt') != attempt:
                        continue
                    scope = 'tooling' if job == 'lint' and row.get('id') != 'repo.lint' else job
                    if scope in ('doctests', 'clippy'):
                        scope = 'rust'
                    if scope in keys:
                        row['inputKey'] = keys[scope]
                    print(json.dumps(row), file=output)


def tooling(cmd):
    start = monotonic()
    passed = []
    success = False
    try:
        failed = False
        with subprocess.Popen(cmd, stdout=subprocess.PIPE, encoding='utf8') as proc:
            for line in proc.stdout:
                print(line, end='')
                test = json.loads(line)
                ok = complete(test)
                report(test['check'], 'passed' if ok else 'failed', test.get('durationMs', 0), test['metrics'])
                if ok:
                    passed.append(test['check'])
                else:
                    failed = True
                    print(f"Incomplete tooling test: {test['check']}", file=sys.stderr)
        success = proc.returncode == 0 and not failed and bool(passed)
    finally:
        report('repo.tooling', 'passed' if success else 'failed', (monotonic() - start) * 1000)
    if not success:
        raise SystemExit(1)
    record(passed)


def finish(root):
    cert = json.loads((root / 'coverage-plan' / 'coverage.json').read_bytes())
    reports = (json.loads(line) for path in root.glob('coverage-*/passed.jsonl') for line in path.read_bytes().splitlines())
    verified = merge(cert, reports)
    if 'queue_base' in cert:
        verified.update(queue_base=cert['queue_base'], queue_receipts=cert['queue_receipts'])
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
            if not result.wasSuccessful() or result.skipped or result.expectedFailures:
                raise SystemExit(1)
            record(result.passed)
        case ['verify']:
            verify()
        case ['tooling', command, *args]:
            tooling([command, *args])
        case ['history', directory]:
            history(Path(directory), int(os.environ['GITHUB_RUN_ATTEMPT']))
        case ['finish', directory]:
            finish(Path(directory))
        case _:
            raise SystemExit('Expected a runner or finish')
