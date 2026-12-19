from itertools import islice
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from urllib.parse import urlencode


def api(path):
    result = subprocess.run(['gh', 'api', f"repos/{os.environ['GITHUB_REPOSITORY']}/actions/{path}"],
                            stdout=subprocess.PIPE, timeout=15, check=True)
    return json.loads(result.stdout)


def same_pr(run, pr, repo):
    return (run['event'] == 'pull_request' and run['conclusion'] in ('failure', 'success')
            and not run.get('display_title', '').startswith('Metadata only #')
            and run['head_repository'] and run['head_repository']['full_name'] == repo
            and run['head_branch'] == pr['head']['ref']
            and any(p['number'] == pr['number'] and p['base']['sha'] == pr['base']['sha']
                    for p in run['pull_requests']))


def runs(event, **filters):
    query = urlencode(dict(event=event, status='completed', per_page=8, **filters))
    try:
        candidates = api('workflows/ci.yml/runs?' + query)['workflow_runs']
    except (subprocess.SubprocessError, OSError, json.JSONDecodeError, KeyError) as error:
        print(f'::warning::Cannot list CI runs for {query}: {error}', file=sys.stderr)
        return
    for run in candidates:
        if (run['event'] == event and run['status'] == 'completed'
                and run['conclusion'] in ('success', 'failure')
                and str(run['id']) != os.getenv('GITHUB_RUN_ID')
                and (run['head_repository'] or {}).get('full_name') == os.environ['GITHUB_REPOSITORY']
                and not run.get('display_title', '').startswith('Metadata only #')):
            yield run


def receipt(run):
    try:
        return download_receipt(run)
    except (subprocess.SubprocessError, OSError, json.JSONDecodeError, KeyError) as error:
        print(f"::warning::Cannot use receipt for run {run['id']}: {error}", file=sys.stderr)
        return None


def download_receipt(run):
    with tempfile.TemporaryDirectory() as folder:
        subprocess.run(['gh', 'run', 'download', str(run['id']), '--name', 'verified-jobs', '--dir', folder],
                       timeout=15, check=True, stdout=subprocess.DEVNULL)
        verified = json.loads((Path(folder) / 'verified.json').read_bytes())
    jobs = api(f"runs/{run['id']}/jobs?per_page=100")['jobs']
    passed = {job['name']: [step['name'] for step in job['steps'] if step['conclusion'] == 'success']
              for job in jobs if job['conclusion'] == 'success' and job['head_sha'] == run['head_sha']}
    return run['id'], passed, verified


def queue_runs(**filters):
    for run in runs('merge_group', **filters):
        if run['head_branch'].startswith('gh-readonly-queue/main/'):
            yield run


def group_runs(base, head):
    merges = subprocess.check_output(['git', 'rev-list', '--first-parent', '--merges', '--parents',
                                      f'{base}..{head}'], text=True)
    seen = set()

    def unique(candidates):
        for run in candidates:
            if run['id'] not in seen:
                seen.add(run['id'])
                yield run

    for sha in dict.fromkeys(parent for line in merges.splitlines() for parent in line.split()[2:]):
        matching = (run for run in runs('pull_request', head_sha=sha) if run['head_sha'] == sha)
        yield from islice(unique(matching), 2)
    yield from islice(unique(queue_runs()), 3)


def history(event):
    pr = event.get('pull_request')
    group = event.get('merge_group')
    push = os.getenv('GITHUB_EVENT_NAME') == 'push'
    base = group['base_sha'] if group else pr['base']['sha'] if pr else event.get('before', '')
    if group and subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip() != group['head_sha']:
        raise ValueError('Checkout does not match merge group head')
    if not (group or pr or push):
        return base, []
    try:
        if group:
            if group.get('base_ref') != 'refs/heads/main':
                return base, []
            return base, [item for run in group_runs(base, group['head_sha']) if (item := receipt(run))]
        if push and event['ref'] == 'refs/heads/main':
            sha = os.environ['GITHUB_SHA']
            for run in queue_runs(head_sha=sha):
                if run['head_sha'] != sha or run['conclusion'] != 'success':
                    continue
                item = receipt(run)
                if item and item[2].get('queue_base') == base:
                    return base, [item, *item[2]['queue_receipts']]
            return base, []
        repo = os.environ['GITHUB_REPOSITORY']
        if pr and (pr['head']['repo'] or {}).get('full_name') != repo:
            return base, []
        branch = pr['head']['ref'] if pr else event['ref'].removeprefix('refs/heads/')
        current = pr['head']['sha'] if pr else event['after']
        if not pr:
            base = ''
        receipts = []
        for run in runs('pull_request' if pr else 'push', branch=branch):
            head = run['head_sha']
            if pr and not same_pr(run, pr, repo):
                continue
            if subprocess.run(['git', 'merge-base', '--is-ancestor', head, current]).returncode:
                continue
            if (run['conclusion'] == 'success' and head != current
                    and (not base or not subprocess.run(['git', 'merge-base', '--is-ancestor', base, head]).returncode)):
                return head, receipts
            if item := receipt(run):
                receipts.append(item)
        return base, receipts
    except (subprocess.SubprocessError, OSError, json.JSONDecodeError, KeyError) as error:
        print(f'::warning::CI history unavailable; running without reuse: {error}', file=sys.stderr)
        return base, []


def schedule(plan, receipts):
    keys = {name: job['key'] for name, job in plan['jobs'].items()}
    outputs = {'rust_plan': plan['rust'], 'rust': bool(plan['rust'])}
    decisions = []

    def matching(key, job, stage):
        return ((run, step.removeprefix('Inputs ')) for run, jobs, verified in receipts
                if stage is None or verified.get(key + stage) == keys[key]
                for step in jobs.get(job, ()) if step == 'Inputs ' + keys[key])

    def needed(key, job, stage=''):
        run, receipt = next(matching(key, job, stage), (None, None))
        decisions.append((job, run, key + stage, receipt))
        return run is None

    for name in ('lint', 'theme', 'formal'):
        outputs[name + '_key'] = keys.get(name, '')
        outputs[name] = plan[name] and needed(name, name)

    def is_macos(os_name):
        return os_name.startswith('macos')

    macos_os = (next((row['os'] for row in plan['desktop'] if row['platform'] == 'macos'), None)
                or next((runner for runner in (*plan['go'], *plan['rust']) if is_macos(runner)), None))
    macos_job = f'macOS ({macos_os})' if macos_os else ''

    outputs['go_key'] = {runner: keys[f'go:{runner}'] for runner in plan['go']}
    outputs['go_os'] = [runner for runner in plan['go'] if not is_macos(runner) and needed(f'go:{runner}', f'backend / Go ({runner})')]
    macos_go = bool(macos_os and macos_os in plan['go'] and needed(f'go:{macos_os}', macos_job))

    outputs['rust_key'] = {runner: keys[f'rust:{runner}'] for runner in plan['rust']}
    pending, done, sources = [], [], {}
    macos_rust, macos_rust_done = False, []
    for runner in plan['rust']:
        key = f'rust:{runner}'
        stages = {'units': 'Unit and binary tests', 'integrations': 'Integration tests'}
        if is_macos(runner):
            complete = [name for name in stages if not needed(key, macos_job, ':' + name)]
            if len(complete) < len(stages):
                macos_rust = True
                macos_rust_done = complete
            continue
        prefix = f'backend / Rust backend ({runner}) / '
        complete = [name for name, stage in stages.items() if not needed(key, prefix + stage, ':' + name)]
        clippy = not needed(key, prefix + 'Clippy', ':clippy')
        if len(complete) < len(stages) or not clippy:
            pending.append(runner)
            done.extend(f'{name}:{runner}' for name in complete)
            if clippy:
                done.append(f'clippy:{runner}')
            sources[runner] = [run for run, _ in matching(key, prefix + 'Compile', None)]
    outputs['rust_os'] = pending
    outputs['rust_done'] = done
    outputs['rust_sources'] = sources
    outputs['desktop'] = []
    outputs['addon_sources'] = {}
    macos_desktop = None
    for row in plan['desktop']:
        key = f"desktop:{row['platform']}"
        if row['addon']:
            job = macos_job if row['platform'] == 'macos' else f"Desktop ({row['os']})"
            outputs['addon_sources'][row['platform']] = [run for run, jobs, verified in receipts
                                                        if key in verified and 'Inputs ' + verified[key] in jobs.get(job, ())]
        if row['platform'] == 'macos':
            if needed(key, macos_job):
                macos_desktop = row | {'key': keys[key]}
        elif needed(key, f"Desktop ({row['os']})"):
            outputs['desktop'].append(row | {'key': keys[key]})
    outputs['macos'] = ({
        'os': macos_os,
        'go': macos_go,
        'go_key': keys[f'go:{macos_os}'] if macos_go else '',
        'rust': macos_rust,
        'rust_key': keys[f'rust:{macos_os}'] if macos_rust else '',
        'rust_plan': plan['rust'][macos_os] if macos_rust else None,
        'rust_done': macos_rust_done,
        'desktop': macos_desktop,
    } if macos_os and (macos_go or macos_rust or macos_desktop) else None)
    return outputs, decisions


def main():
    path = Path(os.environ.get('RUNNER_TEMP', '.')) / 'ci-receipts.json'
    if sys.argv[1] == 'history':
        event = json.loads(Path(os.environ['GITHUB_EVENT_PATH']).read_bytes())
        base, receipts = history(event)
        if receipts and os.getenv('GITHUB_EVENT_NAME') == 'push' and event['ref'] == 'refs/heads/main':
            print('queued=true')
        path.write_text(json.dumps(receipts), encoding='utf-8')
        print('base=' + base)
        return
    preview = sys.argv[1] == 'preview'
    receipts = [] if preview else json.loads(path.read_bytes())
    outputs, decisions = schedule(json.load(sys.stdin), receipts)
    reused = {name: key for _, run, name, key in decisions if run is not None}
    sources = [(run, {job: ['Inputs ' + key]}, {name: key}) for job, run, name, key in decisions if run is not None]
    print(json.dumps(dict(outputs=outputs, reused=reused, sources=sources)))
    if preview:
        return
    with open(os.environ['GITHUB_OUTPUT'], 'a', encoding='utf-8') as output:
        for key, value in outputs.items():
            print(f'{key}={value if isinstance(value, str) else json.dumps(value, separators=(",", ":"))}', file=output)
    count = len(reused)
    with open(os.environ['GITHUB_STEP_SUMMARY'], 'a', encoding='utf-8') as summary:
        print(f'### Successful jobs reused: {count}/{len(decisions)}', file=summary)
        for job, run, _, _ in decisions:
            if run:
                url = f"{os.environ['GITHUB_SERVER_URL']}/{os.environ['GITHUB_REPOSITORY']}/actions/runs/{run}"
                print(f'- {job}: [matching inputs]({url})', file=summary)


if __name__ == '__main__':
    main()
