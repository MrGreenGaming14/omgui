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


def history(event):
    if 'merge_group' in event:
        group = event['merge_group']
        if subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip() != group['head_sha']:
            raise ValueError('Checkout does not match merge group head')
        return group['base_sha'], []
    pr = event.get('pull_request')
    if not pr and (os.getenv('GITHUB_EVENT_NAME') != 'push' or event['ref'] == 'refs/heads/main'):
        return event.get('before', ''), []
    base = pr['base']['sha'] if pr else ''
    repo = os.environ['GITHUB_REPOSITORY']
    if pr and (pr['head']['repo'] or {}).get('full_name') != repo:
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
            with tempfile.TemporaryDirectory() as folder:
                download = subprocess.run(['gh', 'run', 'download', str(run['id']), '--name', 'verified-jobs', '--dir', folder],
                                          timeout=15, stdout=subprocess.DEVNULL)
                if download.returncode:
                    continue
                verified = json.loads((Path(folder) / 'verified.json').read_bytes())
            jobs = api(f"runs/{run['id']}/jobs?per_page=100")['jobs']
            passed = {job['name']: [step['name'] for step in job['steps'] if step['conclusion'] == 'success']
                      for job in jobs if job['conclusion'] == 'success' and job['head_sha'] == head}
            receipts.append((run['id'], passed, verified))
    except (subprocess.SubprocessError, json.JSONDecodeError, KeyError) as error:
        print(f'::warning::CI history unavailable; running without reuse: {error}', file=sys.stderr)
        return base, []
    return base, receipts


def schedule(plan, receipts):
    keys = {name: job['key'] for name, job in plan['jobs'].items()}
    outputs = {'rust_plan': plan['rust'], 'rust': bool(plan['rust'])}
    outputs['mutation_key'] = keys.get('mutation', '')
    decisions = []

    def matching(key, job, stage):
        return ((run, step.removeprefix('Inputs ')) for run, jobs, verified in receipts
                if stage is None or verified.get(key + stage) == keys[key]
                for step in jobs.get(job, ()) if step == 'Inputs ' + keys[key])

    def needed(key, job, stage='', verify=True):
        run, receipt = next(matching(key, job, stage if verify else None), (None, None))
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
        clippy = not needed(key, prefix + 'Clippy', ':clippy', verify=False)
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
    macos_desktop = None
    for row in plan['desktop']:
        key = f"desktop:{row['platform']}"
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
        base, receipts = history(json.loads(Path(os.environ['GITHUB_EVENT_PATH']).read_bytes()))
        path.write_text(json.dumps(receipts), encoding='utf-8')
        print('base=' + base)
        return
    preview = sys.argv[1] == 'preview'
    outputs, decisions = schedule(json.load(sys.stdin), [] if preview else json.loads(path.read_bytes()))
    reused = {name: key for _, run, name, key in decisions if run is not None}
    print(json.dumps(dict(outputs=outputs, reused=reused)))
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
