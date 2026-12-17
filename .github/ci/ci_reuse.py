import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
from urllib.parse import urlencode

OS = ('ubuntu-24.04', 'windows-latest', 'macos-latest')


def fingerprints(tree, classify, tests, graph, rows, plan, rust):
    def digest(value):
        return hashlib.sha256(json.dumps(value, sort_keys=True).encode())

    keys = {name: digest([name, plan if name == 'rust' else None]) for name in ('go', 'rust', 'theme', 'lint')}
    desktop = {row['platform']: digest([row, rust]) for row in rows}
    checks = {check['file']: check['tier'] for check in graph['checks']}
    shared = {source for source, _ in graph['edges']}
    for entry in tree.split(b'\0'):
        if not entry:
            continue
        path = os.fsdecode(entry.split(b'\t', 1)[1])
        jobs = classify([path], tests)
        if 'go' in jobs:
            jobs.add('rust')
        if path.startswith('.github/') or '/' not in path:
            jobs = set(keys)
        for name in (jobs | {'lint'}) & keys.keys():
            keys[name].update(entry + b'\0')
        tier = checks.get(path) if path not in shared else None
        for row in rows:
            if tier in ('runtime', 'lifecycle') and path not in row['runtime_files']:
                continue
            if tier == 'native' and row['native'] != 'full' and path.removeprefix('desktop/') not in row['native'].split():
                continue
            desktop[row['platform']].update(entry + b'\0')
    return {name: key.hexdigest() for name, key in (keys | desktop).items()}


def api(path):
    result = subprocess.run(['gh', 'api', f"repos/{os.environ['GITHUB_REPOSITORY']}/actions/{path}"],
                            stdout=subprocess.PIPE, timeout=15, check=True)
    return json.loads(result.stdout)


def same_pr(run, pr, repo):
    return (run['event'] == 'pull_request' and run['conclusion'] in ('failure', 'success')
            and run['head_repository'] and run['head_repository']['full_name'] == repo
            and run['head_branch'] == pr['head']['ref']
            and any(p['number'] == pr['number'] and p['base']['sha'] == pr['base']['sha']
                    for p in run['pull_requests']))


def history(event):
    pr = event.get('pull_request')
    if not pr and (os.getenv('GITHUB_EVENT_NAME') != 'push' or event['ref'] == 'refs/heads/main'):
        return event.get('before', ''), []
    base = pr['base']['sha'] if pr else ''
    repo = os.environ['GITHUB_REPOSITORY']
    if pr and (pr['head']['repo'] or {}).get('full_name') != repo:
        return base, []
    if os.getenv('CI_INTEGRATIONS') not in ('', None, 'select'):
        return base, []
    branch = pr['head']['ref'] if pr else event['ref'].removeprefix('refs/heads/')
    current = pr['head']['sha'] if pr else event['after']
    query = urlencode(dict(event='pull_request' if pr else 'push', branch=branch, status='completed', per_page=8))
    receipts = []
    try:
        for run in api('workflows/ci.yml/runs?' + query)['workflow_runs']:
            head = run['head_sha']
            if str(run['id']) == os.getenv('GITHUB_RUN_ID') or run['conclusion'] not in ('success', 'failure'):
                continue
            if pr and not same_pr(run, pr, repo):
                continue
            if base and subprocess.run(['git', 'merge-base', '--is-ancestor', base, head]).returncode:
                continue
            if subprocess.run(['git', 'merge-base', '--is-ancestor', head, current]).returncode:
                continue
            if run['conclusion'] == 'success':
                if head != current:
                    return head, receipts
                continue
            if subprocess.run(['git', 'diff', '--quiet', head, current, '--', '.github']).returncode:
                continue
            jobs = api(f"runs/{run['id']}/jobs?per_page=100")['jobs']
            passed = {job['name']: [step['name'] for step in job['steps'] if step['conclusion'] == 'success']
                      for job in jobs if job['conclusion'] == 'success' and job['head_sha'] == head}
            receipts.append((run['id'], passed))
    except (subprocess.SubprocessError, json.JSONDecodeError, KeyError) as error:
        print(f'::warning::CI history unavailable; running without reuse: {error}', file=sys.stderr)
        return base, []
    return base, receipts


def schedule(plan, receipts):
    keys = json.loads(plan['inputs'])
    outputs = {'rust_plan': plan['rust_plan'], 'rust': plan['rust']}
    decisions = []

    def needed(key, job, stage=None):
        for run, passed in receipts:
            if 'Inputs ' + keys[key] in passed.get(job, ()) and (not stage or stage in passed):
                decisions.append((stage or job, run))
                return False
        decisions.append((stage or job, None))
        return True

    for key in ('lint', 'theme'):
        outputs[key + '_key'] = keys[key]
        outputs[key] = str(plan.get(key, 'true') == 'true' and needed(key, key)).lower()
    outputs['go_key'] = keys['go']
    outputs['go_os'] = json.dumps([label for label in OS if plan['go'] == 'true' and needed('go', f'backend / Go ({label})')])
    outputs['rust_key'] = keys['rust']
    pending, done, sources = [], [], {}
    if plan['rust'] == 'true':
        for label in OS:
            prefix = f'backend / Rust backend ({label}) / '
            stages = {'units': 'Unit and binary tests', 'integrations': 'Integration tests'}
            complete = [name for name, stage in stages.items() if not needed('rust', prefix + 'Compile', prefix + stage)]
            if len(complete) < len(stages):
                pending.append(label)
                done.extend(f'{name}:{label}' for name in complete)
                sources[label] = [run for run, jobs in receipts
                                  if 'Inputs ' + keys['rust'] in jobs.get(prefix + 'Compile', ())]
    outputs['rust_os'] = json.dumps(pending)
    outputs['rust_done'] = json.dumps(done)
    outputs['rust_sources'] = json.dumps(sources)
    rows = json.loads(plan['desktop'])
    outputs['desktop'] = json.dumps([row | {'key': keys[row['platform']]} for row in rows
                                     if needed(row['platform'], f"Desktop ({row['os']})")])
    return outputs, decisions


def main():
    path = Path(os.environ['RUNNER_TEMP']) / 'ci-receipts.json'
    if sys.argv[1] == 'history':
        base, receipts = history(json.loads(Path(os.environ['GITHUB_EVENT_PATH']).read_bytes()))
        path.write_text(json.dumps(receipts), encoding='utf-8')
        print('base=' + base)
        return
    proof = json.loads(Path(sys.argv[1]).read_bytes())
    plan = dict(line.split('=', 1) for line in proof['plan'].splitlines())
    outputs, decisions = schedule(plan, json.loads(path.read_bytes()))
    for key, value in outputs.items():
        print(f'{key}={value}')
    count = sum(run is not None for _, run in decisions)
    with open(os.environ['GITHUB_STEP_SUMMARY'], 'a', encoding='utf-8') as summary:
        print(f'### Successful jobs reused: {count}/{len(decisions)}', file=summary)
        for job, run in decisions:
            if run:
                url = f"{os.environ['GITHUB_SERVER_URL']}/{os.environ['GITHUB_REPOSITORY']}/actions/runs/{run}"
                print(f'- {job}: [matching inputs]({url})', file=summary)


if __name__ == '__main__':
    main()
