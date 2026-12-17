import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tomllib


RECORD = Path('.github/ci/lint-exceptions.json')
PROTECTED = ['tooling/lint/', 'crates/omgui-api-lint/', str(RECORD), '.github/ci/lint-fixtures.json',
             'desktop/knip.json', 'tooling/verification/drift.ts', 'tooling/mutation/']


def git(*args):
    return subprocess.check_output(['git', *args], text=True)


def ignores(value):
    if isinstance(value, list):
        return sum(map(ignores, value))
    if not isinstance(value, dict):
        return 0
    total = 0
    for key, item in value.items():
        if key == 'ignoreIssues':
            total += sum(map(len, item.values()))
        elif key.startswith('ignore'):
            total += int(item) if isinstance(item, bool) else len(item)
        else:
            total += ignores(item)
    return total


def counts():
    imports = json.loads(Path('tooling/lint/imports.json').read_text())
    paths = json.loads(Path('tooling/lint/exempt-paths.json').read_text())
    result = {
        'allow': sum(map(len, imports['allow'].values())),
        'typeOnlyAcross': len(imports['typeOnlyAcross']),
        'comments': sum(map(len, paths.values())),
        'rust': 0,
        'knip': ignores(json.loads(Path('desktop/knip.json').read_text())),
        'machete': 0,
    }
    files = git('ls-files', '-z', '--cached', '--others', '--exclude-standard', '--',
                'crates/*.rs', 'desktop/addon/*.rs', 'Cargo.toml', '*/Cargo.toml')
    for name in files.split('\0'):
        path = Path(name)
        if not path.is_file():
            continue
        if path.suffix == '.rs':
            for attribute in re.findall(r'#!?\s*\[\s*((?:allow|expect|cfg_attr)\b[^\]]*)\]', path.read_text()):
                result['rust'] += len(re.findall(r'\b(?:allow|expect)\s*\(', attribute))
        else:
            manifest = tomllib.loads(path.read_text())
            for section in ('package', 'workspace'):
                metadata = manifest.get(section, {}).get('metadata', {})
                result['machete'] += len(metadata.get('cargo-machete', {}).get('ignored', []))
    return result


def enforce(event, base, write):
    if 'pull_request' in event:
        pr = event['pull_request']
        base = pr['base']['sha']
        if not any(label['name'] == 'policy-change' for label in pr['labels']):
            changed = git('diff', '--no-renames', '--name-only', base, pr['head']['sha'], '--', *PROTECTED)
            if changed:
                raise SystemExit(f'Lint policy changes require the policy-change label:\n{changed}')
    elif 'merge_group' in event:
        base = event['merge_group']['base_sha']
    actual = counts()
    if base and git('ls-tree', base, '--', str(RECORD)):
        previous = json.loads(git('show', f'{base}:{RECORD}'))
        for kind, count in actual.items():
            if count > previous[kind]:
                raise SystemExit(f'{kind} exceptions increased from {previous[kind]} to {count}')
    if write:
        RECORD.write_text(json.dumps(actual, indent=2) + '\n')
    elif actual != json.loads(RECORD.read_text()):
        raise SystemExit(f'Stale {RECORD}: expected {actual}. Run python3 tooling/lint/policy.py --write')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--base')
    parser.add_argument('--write', action='store_true')
    args = parser.parse_args()
    payload = os.environ.get('GITHUB_EVENT_PATH')
    enforce(json.loads(Path(payload).read_text()) if payload else {}, args.base, args.write)
