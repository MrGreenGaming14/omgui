from base64 import b64encode
from fnmatch import fnmatchcase
from html import escape
import json
import os
import re
import subprocess
from tempfile import TemporaryDirectory
from time import sleep
from urllib.error import HTTPError
from urllib.parse import quote, urlencode
from urllib.request import Request, urlopen


def api(method, path, **data):
    url = f"{os.environ['GITHUB_API_URL']}/repos/{os.environ['GITHUB_REPOSITORY']}/{path}"
    token = os.environ['ACTIONS_TOKEN' if path.startswith(('actions/', 'environments/')) else 'QUEUE_TOKEN']
    headers = {'Authorization': 'Bearer ' + token, 'Content-Type': 'application/json'}
    request = Request(url, method=method, headers=headers, data=json.dumps(data).encode() if data else None)
    with urlopen(request, timeout=30) as response:
        return json.load(response)


def require_environment(request):
    policy = request('GET', 'environments/queue')['deployment_branch_policy']
    if not policy or not policy['custom_branch_policies'] or policy['protected_branches']:
        raise RuntimeError('The queue environment must restrict deployments to the main branch only')
    rules = request('GET', 'environments/queue/deployment-branch-policies')
    if rules['total_count'] != 1 or [(r['type'], r['name']) for r in rules['branch_policies']] != [('branch', 'main')]:
        raise RuntimeError('The queue environment must allow only the main branch, not tags or other branches')


def pages(request, path, key=None, **params):
    page = 1
    while True:
        query = urlencode(dict(params, per_page=100, page=page))
        result = request('GET', f'{path}?{query}')
        rows = result[key] if key else result
        yield from rows
        if len(rows) < 100:
            return
        page += 1


def live_tip(branch, request):
    try:
        return request('GET', 'git/ref/heads/' + quote(branch, safe='/'))['object']['sha']
    except HTTPError as error:
        if error.code != 404:
            raise
        return None


def local_head(pr, repo):
    return (pr['head']['repo'] or {}).get('full_name') == repo


def destination(repo, branch, request):
    seen = set()
    while branch != 'main':
        if branch in seen:
            raise RuntimeError('Cycle in merged stack parents')
        seen.add(branch)
        parents = pages(request, 'pulls', state='all', head=f"{repo.split('/')[0]}:{branch}", sort='created', direction='desc')
        parent = None
        for candidate in parents:
            if not local_head(candidate, repo) or candidate['head']['ref'] != branch:
                continue
            if candidate['state'] == 'open':
                return branch, live_tip(branch, request)
            if not parent and candidate['merged_at']:
                parent = candidate
        if not parent:
            break
        branch = parent['base']['ref']
    return branch, live_tip(branch, request)


def controls(git):
    main = 'refs/heads/main'
    names = git('ls-tree', '-rz', '--name-only', main).split('\0')
    documents = [name for name in names if name.startswith(('.github/workflows/', '.github/actions/'))
                 and name.endswith(('.yml', '.yaml'))]
    if not any(name.startswith('.github/workflows/') for name in documents):
        raise RuntimeError('Cannot identify trusted workflows on main')
    sources = [git('show', f'{main}:{name}') for name in documents]
    for name in names:
        if name.rsplit('/', 1)[-1] == 'package.json':
            package = json.loads(git('show', f'{main}:{name}'))
            sources.extend(package.get('scripts', {}).values())
    text = '\n'.join(sources).lower().replace('\\\n', '').replace('\\', '/')
    paths = re.sub(r'\$\{\{[^}]+\}\}|\$\{[^}]+\}|\$\w+', '*', text)
    patterns = set(re.findall(r'[\w.+-]*[?*][\w.?*+-]*\.[\w.+-]+', paths))
    for stem, extensions in re.findall(r'([\w.*?-]+\.)\{([\w,]+)\}', paths):
        patterns.update(stem + extension for extension in extensions.split(','))
    chains = re.findall(r'((?:[\w.+-]+/)*[\w.+-]+)/[\w.*?+-]+\.(?:[cm]?[jt]s|py|sh|ps1)\b', paths)
    chains += re.findall(r'''uses:\s*['"]?\./((?:[\w.+-]+/)*[\w.+-]+)''', paths)
    script_dirs = {tuple(part for part in chain.split('/') if part not in ('.', '..')) for chain in chains} - {()}

    def protected(path):
        parts = path.lower().split('/')
        name = parts[-1]
        return (parts[0] == 'tooling' or any(part.startswith('.') or part == 'node_modules' for part in parts)
                or not re.fullmatch(r'[\w./+-]+', path)
                or name in ('build.rs', 'go.mod', 'go.sum') or name.startswith(('go.work', 'rust-toolchain', 'cargo.'))
                or name.endswith(('.json', '.jsonc', '.toml', '.yaml', '.yml', '.ini', '.cfg', '.conf', '.lock'))
                or re.search(r'(?:lint|config|golangci)(?:rc)?(?:\.|$)', name) is not None
                or name in text or any(fnmatchcase(name, pattern) for pattern in patterns)
                or any(len(chain) < len(parts) and tuple(parts[-1 - len(chain):-1]) == chain for chain in script_dirs))

    return protected


def changed_controls(git, base, head):
    protected = controls(git)
    for source in (base, 'refs/heads/main'):
        diff = git('diff', '--no-renames', '--raw', '-z', source, head, '--').split('\0')
        for index in range(0, len(diff) - 1, 2):
            before, after, *_ = diff[index].removeprefix(':').split()
            if {before, after} - {'000000', '100644'} or protected(diff[index + 1]):
                return True
    return False


class Objects:
    def __init__(self, folder):
        self.folder = folder
        auth = b64encode(('x-access-token:' + os.environ['QUEUE_TOKEN']).encode()).decode()
        self.env = dict(os.environ, GIT_CONFIG_COUNT='1', GIT_CONFIG_KEY_0=f"http.{os.environ['GITHUB_SERVER_URL']}/.extraheader",
                        GIT_CONFIG_VALUE_0='Authorization: Basic ' + auth)
        remote = subprocess.check_output(['git', 'remote', 'get-url', 'origin'], text=True, timeout=10).strip()
        self.git('init', '--bare', '--quiet', '--template=', '--initial-branch=stack')
        self.git('remote', 'add', 'origin', remote)

    def git(self, *args):
        return subprocess.check_output(['git', '-c', 'user.name=github-actions[bot]',
                                        '-c', 'user.email=41898282+github-actions[bot]@users.noreply.github.com', *args],
                                       cwd=self.folder, env=self.env, text=True, timeout=90).strip()

    def prepare(self, branch, base, head, tree):
        if branch == 'main':
            raise ValueError('Only manual merges are allowed into main')
        ref = f'refs/heads/{branch}'
        self.git('check-ref-format', ref)
        self.git('fetch', '--no-tags', '--filter=blob:none', 'origin', ref, head, 'refs/heads/main:refs/heads/main')
        if self.git('rev-parse', 'FETCH_HEAD') != base:
            return
        self.git('merge-base', '--is-ancestor', base, head)
        if self.git('rev-parse', f'{head}^{{tree}}') != tree:
            raise RuntimeError('Verified merge tree does not match the up-to-date head')
        if changed_controls(self.git, base, head):
            print('Manual merge required: verification inputs differ from the base or main.')
            return
        return self.git('commit-tree', tree, '-p', base, '-p', head, '-m', f'Merge {head} into {branch}')

    def publish(self, branch, base, commit):
        if branch == 'main':
            raise ValueError('Only manual merges are allowed into main')
        ref = f'refs/heads/{branch}'
        self.git('push', f'--force-with-lease={ref}:{base}', 'origin', f'{commit}:{ref}')


def conflicts(base, head):
    with TemporaryDirectory() as folder:
        objects = Objects(folder)
        objects.git('fetch', '--no-tags', '--filter=blob:none', 'origin', base, head)
        result = subprocess.run(['git', 'merge-tree', '--write-tree', '--name-only', '-z', base, head],
                                cwd=folder, env=objects.env, stdout=subprocess.PIPE, timeout=90)
        if result.returncode == 0:
            return []
        if result.returncode != 1:
            result.check_returncode()
        return [p.decode('utf-8', 'replace') for p in result.stdout.split(b'\0\0', 1)[0].split(b'\0')[1:]]


def label(number, request):
    try:
        request('GET', 'labels/conflict')
    except HTTPError as error:
        if error.code != 404:
            raise
        try:
            request('POST', 'labels', name='conflict', color='b60205')
        except HTTPError as race:
            if race.code != 422:
                raise
            request('GET', 'labels/conflict')
    request('POST', f'issues/{number}/labels', labels=['conflict'])


def labeled(pr, name):
    return any(item['name'] == name for item in pr['labels'])


def comment(number, body, request):
    path = f'issues/{number}/comments'
    if not any(item['body'] == body for item in pages(request, path)):
        request('POST', path, body=body)


def manual_sync(pr, reason, request):
    number = pr['number']
    comment(number, f'Automatic update unavailable: {reason}. Run `node tooling/omgui-dev.mjs task sync {number}`.', request)


def notify(pr, base, request):
    number = pr['number']
    files = conflicts(base, pr['head']['sha'])
    if not files:
        raise RuntimeError(f'GitHub reported a conflict for #{number} but git found no conflicting files')
    if not labeled(pr, 'conflict'):
        label(number, request)
    paths = '\n'.join(escape(path) for path in files)
    body = (f'GitHub could not update this branch from its base. Run `node tooling/omgui-dev.mjs task sync {number}`, '
            f'resolve any conflicts and push the result.\n\nConflicting files:\n<pre>{paths}</pre>')
    comment(number, body, request)


def writable(pr, repo):
    return pr['state'] == 'open' and not pr['draft'] and local_head(pr, repo) and pr['head']['ref'] != 'main'


def update(repo, pr, base, request):
    path = f"pulls/{pr['number']}"
    branch = pr['base']['ref']
    for attempt in range(2):
        if not writable(pr, repo) or pr['base']['ref'] != branch:
            return
        head = pr['head']['sha']
        if not request('GET', f'compare/{base}...{head}?per_page=1')['behind_by']:
            return 'current'
        files = request('GET', f'compare/{head}...{base}?per_page=1')['files']
        if len(files) >= 300:
            manual_sync(pr, "the comparison reached GitHub's 300-file limit", request)
            return
        if any(name.startswith('.github/workflows/') for file in files
               for name in (file['filename'], file.get('previous_filename', ''))):
            manual_sync(pr, 'the base changes workflows', request)
            return
        try:
            request('PUT', path + '/update-branch', expected_head_sha=head)
            return 'updated'
        except HTTPError as error:
            if error.code not in (403, 409, 422):
                raise
            if error.code == 403:
                manual_sync(pr, 'GitHub denied the branch update', request)
                return
            message = json.load(error)['message'].lower()
            if 'workflow' in message:
                manual_sync(pr, 'workflow write access is intentionally disabled', request)
                return
            pr = request('GET', path)
            if not writable(pr, repo) or pr['base']['ref'] != branch:
                return
            base = live_tip(branch, request)
            if not base:
                return
            if pr['head']['sha'] != head:
                if attempt:
                    return
                continue
            if 'no new commits' in message:
                return
            if error.code == 409 or pr['mergeable'] is False or 'conflict' in message:
                notify(pr, base, request)
                return
            raise


def verified(repo, pr, base, request):
    head = pr['head']['sha']
    prefix = f"CI #{pr['number']} "
    runs = pages(request, 'actions/workflows/ci.yml/runs', 'workflow_runs', event='pull_request', head_sha=head)
    run = max((r for r in runs if r['display_title'].startswith(prefix)), key=lambda r: r['run_number'], default=None)
    if not run or run['conclusion'] != 'success' or (run['head_repository'] or {}).get('full_name') != repo:
        return
    merge, _, branch = run['display_title'][len(prefix):].partition(' ')
    if branch != pr['base']['ref'] or len(merge) != 40 or any(c not in '0123456789abcdef' for c in merge):
        return
    commit = request('GET', f'git/commits/{merge}')
    if [p['sha'] for p in commit['parents']] != [base, head]:
        return
    jobs = pages(request, f"actions/runs/{run['id']}/attempts/{run['run_attempt']}/jobs", 'jobs')
    passed = {job['name'] for job in jobs if job['conclusion'] == 'success'}
    if not {'Plan CI', 'coverage', 'setup'} <= passed:
        return
    latest = request('GET', f"actions/runs/{run['id']}")
    if (latest['event'] == 'pull_request' and latest['path'] == '.github/workflows/ci.yml' and
            (latest['head_repository'] or {}).get('full_name') == repo and
            latest['head_sha'] == head and latest['run_attempt'] == run['run_attempt'] and
            latest['conclusion'] == 'success' and latest['display_title'] == run['display_title']):
        return commit['tree']['sha']


def authorized(number, request):
    events = pages(request, f'issues/{number}/events')
    last = max((e for e in events if e['event'] in ('labeled', 'unlabeled') and e['label']['name'] == 'automerge'),
               key=lambda e: e['id'], default=None)
    if not last or last['event'] != 'labeled' or not last['actor']:
        return False
    login = quote(last['actor']['login'], safe='')
    try:
        access = request('GET', f'collaborators/{login}/permission')
    except HTTPError as error:
        if error.code == 404:
            return False
        raise
    return access['permission'] in ('admin', 'write', 'maintain') and access['user']['id'] == last['actor']['id']


def cleanup(repo, pr, request):
    branch = pr['head']['ref']
    head = pr['head']['sha']
    if not branch.startswith('task/') or live_tip(branch, request) != head:
        return
    for delay in (0, 1, 2, 4, 8):
        if delay:
            sleep(delay)
        merged = request('GET', f"pulls/{pr['number']}")
        if (not local_head(merged, repo) or merged['head']['ref'] != branch or
                merged['head']['sha'] != head or merged['base']['ref'] != pr['base']['ref']):
            return
        if merged['merged_at']:
            break
    else:
        return
    for other in pages(request, 'pulls', state='open'):
        if other['base']['ref'] == branch or (local_head(other, repo) and other['head']['ref'] == branch):
            return
    ref = f'refs/heads/{branch}'
    with TemporaryDirectory() as folder:
        Objects(folder).git('push', f'--force-with-lease={ref}:{head}', 'origin', f':{ref}')


def merge_verified(repo, pr, base, request):
    branch = pr['base']['ref']
    if branch == 'main' or not writable(pr, repo) or not labeled(pr, 'automerge'):
        return
    tree = verified(repo, pr, base, request)
    if not tree:
        return
    head = pr['head']['sha']
    with TemporaryDirectory() as folder:
        objects = Objects(folder)
        commit = objects.prepare(branch, base, head, tree)
        if not commit or not authorized(pr['number'], request):
            return
        current = request('GET', f"pulls/{pr['number']}")
        if (not writable(current, repo) or not labeled(current, 'automerge') or current['base']['ref'] != branch or
                current['head']['sha'] != head or current['head']['ref'] != pr['head']['ref'] or
                destination(repo, branch, request) != (branch, base)):
            return
        objects.publish(branch, base, commit)
        return 'merged'


def retarget(repo, pr, branch, request):
    original = pr['base']['ref']
    if original == branch:
        return pr
    if local_head(pr, repo) and pr['head']['ref'] in ('main', branch):
        return
    path = f"pulls/{pr['number']}"
    pr = request('GET', path)
    if pr['state'] == 'open' and pr['base']['ref'] == original:
        return request('PATCH', path, base=branch)


def refresh(repo, pr, branch, base, advanced, request):
    path = f"pulls/{pr['number']}"
    if labeled(pr, 'conflict'):
        pr = request('GET', path)
        if pr['base']['ref'] != branch or pr['state'] != 'open':
            return
        if pr['mergeable'] is False or (pr['mergeable'] is None and conflicts(base, pr['head']['sha'])):
            return
        request('DELETE', f"issues/{pr['number']}/labels/conflict")
    if not writable(pr, repo) or (branch == 'main' and advanced):
        return
    status = update(repo, pr, base, request)
    if status == 'current' and branch != 'main':
        return merge_verified(repo, pr, base, request)
    return status


def reconcile(repo, request=api):
    advanced = False
    failures = []
    merged = []
    errors = (OSError, subprocess.SubprocessError, RuntimeError, ValueError, TypeError, KeyError, AttributeError)
    for pr in list(pages(request, 'pulls', state='open', sort='created', direction='asc')):
        try:
            branch, base = destination(repo, pr['base']['ref'], request)
            if not base:
                continue
            current = retarget(repo, pr, branch, request)
            if not current:
                continue
            status = refresh(repo, current, branch, base, advanced, request)
            if status == 'updated' and branch == 'main':
                advanced = True
            if status == 'merged':
                merged.append(current)
        except errors as error:
            error.add_note(f"Reconciling PR #{pr.get('number') if isinstance(pr, dict) else 'unknown'}")
            failures.append(error)
    for pr in merged:
        try:
            cleanup(repo, pr, request)
        except errors as error:
            error.add_note(f"Cleaning up PR #{pr['number']}")
            failures.append(error)
    if failures:
        raise ExceptionGroup('Queue reconciliation failed', failures)


if __name__ == '__main__':
    if os.environ['GITHUB_REF'] != 'refs/heads/main' or not os.getenv('QUEUE_TOKEN'):
        raise SystemExit('Run on main with the queue environment secret QUEUE_TOKEN: a fine-grained PAT for this '
                         'repository only, with Contents and Pull requests both set to Read and write.')
    require_environment(api)
    reconcile(os.environ['GITHUB_REPOSITORY'])
