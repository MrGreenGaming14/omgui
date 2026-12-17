import json
import os
from pathlib import Path
import re
import subprocess
import sys


def suites(root):
    yield 'omgui_netd_test', './...'
    if (root / 'internal/tailscale').is_dir():
        yield 'omgui_netd_test,no_tsnet', './internal/tailscale'


def inventory(root, platforms):
    for platform in platforms:
        for tags, scope in suites(root):
            packages = subprocess.check_output([
                'go', 'list', '-race', '-test', '-tags', tags, '-json=Dir,ImportPath,TestGoFiles,XTestGoFiles', scope,
            ], cwd=root, encoding='utf-8', env={**os.environ, 'GOOS': platform, 'CGO_ENABLED': '1'})
            decoder = json.JSONDecoder()
            offset = 0
            while offset < len(packages):
                pkg, offset = decoder.raw_decode(packages, offset)
                while offset < len(packages) and packages[offset].isspace():
                    offset += 1
                if ' [' in pkg['ImportPath']:
                    continue
                for key in ('TestGoFiles', 'XTestGoFiles'):
                    for name in pkg.get(key, []):
                        path = Path(pkg['Dir'], name).relative_to(root.parent).as_posix()
                        yield dict(platform=platform, path=path, suite=f"go:{tags}:{pkg['ImportPath']}")


def applicable_many(root, tags, scope, sources):
    source_set = {Path(source).resolve() for source in sources}
    packages = subprocess.check_output([
        'go', 'list', '-race', '-trimpath', '-tags', tags, '-test',
        '-json=Dir,ImportPath,GoFiles,CgoFiles,ForTest,Deps,TestGoFiles,XTestGoFiles', scope,
    ], cwd=root, encoding='utf-8')
    decoder = json.JSONDecoder()
    offset = 0
    matched = set()
    tests = []
    while offset < len(packages):
        pkg, offset = decoder.raw_decode(packages, offset)
        while offset < len(packages) and packages[offset].isspace():
            offset += 1
        name = pkg['ImportPath']
        if not pkg.get('ForTest') and any(Path(pkg['Dir'], file).resolve() in source_set for field in ('GoFiles', 'CgoFiles') for file in pkg.get(field, ())):
            matched.add(name)
        if pkg.get('TestGoFiles') or pkg.get('XTestGoFiles') or pkg.get('ForTest'):
            tests.append((pkg.get('ForTest', name), pkg.get('Deps', ())))
    return sorted({name for name, deps in tests if matched and (name in matched or any(dep in matched for dep in deps))})


def applicable(root, tags, scope, source):
    return applicable_many(root, tags, scope, (source,))


def prewarm(root, sources=()):
    noop = 'cmd /c exit 0' if os.name == 'nt' else 'true'
    for tags, scope in suites(root):
        targets = applicable_many(root, tags, scope, sources) if sources else [scope]
        if not targets:
            continue
        subprocess.run(
            ['go', 'test', '-race', '-trimpath', '-buildvcs=false', '-vet=off', '-tags', tags, '-exec', noop, *targets],
            cwd=root,
            check=True,
        )


def run(root, source=None):
    from evidence import record, report
    tested = skipped = False
    for tags, scope in suites(root):
        targets = applicable(root, tags, scope, source) if source else [scope]
        if not targets:
            continue
        args = ['go', 'test', '-race', '-trimpath', '-buildvcs=false', '-count=1', '-bench=.', '-benchtime=1x', '-json', '-tags', tags, *targets]
        broken = failed = False
        passed = set()
        with subprocess.Popen(args, cwd=root, stdout=subprocess.PIPE, encoding='utf-8') as proc:
            for line in proc.stdout:
                event = json.loads(line)
                if 'Output' in event:
                    print(event['Output'], end='', file=sys.stderr if source else sys.stdout)
                if event['Action'].startswith('build-'):
                    broken |= event['Action'] == 'build-fail'
                    continue
                if source:
                    broken |= bool(event.get('FailedBuild'))
                    failed |= event['Action'] == 'fail'
                    if 'Test' in event:
                        tested |= event['Action'] == 'pass'
                        skipped |= event['Action'] == 'skip'
                    if re.match(r'^Benchmark\w+(?:/\S+)?(?:-\d+)?\s+\d+\s+', event.get('Output', '')):
                        tested = True
                    continue
                name = f"go:{tags}:{event['Package']}"
                if event['Action'] in ('pass', 'fail', 'skip'):
                    check = name + ':' + event['Test'] if 'Test' in event else name
                    status = {'pass': 'passed', 'fail': 'failed', 'skip': 'skipped'}[event['Action']]
                    report(check, status, event.get('Elapsed', 0) * 1000)
                    if status == 'passed':
                        passed.add(check)
                elif match := re.match(r'^(Benchmark\w+)(?:/\S+)?(?:-\d+)?\s+\d+\s+', event.get('Output', '')):
                    passed.add(name + ':' + match[1])
        if proc.returncode:
            if source and (broken or failed):
                return 'unviable' if broken else 'killed'
            raise SystemExit(proc.returncode)
        if not source:
            record(passed)
    return 'survived' if tested else 'skipped' if skipped else 'unexercised'


if __name__ == '__main__':
    root = Path.cwd() / 'netd'
    if sys.argv[1:] == ['test']:
        run(root)
    elif sys.argv[1] == 'mutation':
        print(run(root, Path.cwd() / sys.argv[2]))
    elif sys.argv[1] == 'prewarm':
        prewarm(root, [Path.cwd() / path for path in sys.argv[2:]])
    else:
        print(json.dumps(list(inventory(root, sys.argv[1:]))))
