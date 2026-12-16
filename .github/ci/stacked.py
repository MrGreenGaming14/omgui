from base64 import b64encode
from html import escape
import json
import os
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.error import HTTPError
from urllib.request import Request, urlopen


OPEN_PULLS = '''
query($owner: String!, $name: String!, $base: String, $since: DateTime, $stack: Boolean!, $after: String) {
  repository(owner: $owner, name: $name) {
    pullRequests(first: 100, after: $after, states: OPEN, baseRefName: $base,
                 orderBy: {field: CREATED_AT, direction: ASC}) {
      pageInfo { hasNextPage endCursor }
      nodes {
        number baseRefName headRefOid isDraft isCrossRepository
        mergeable @skip(if: $stack)
        timelineItems(last: 1, itemTypes: [BASE_REF_CHANGED_EVENT], since: $since) @include(if: $stack) {
          nodes { ... on BaseRefChangedEvent { previousRefName currentRefName } }
        }
      }
    }
  }
}
'''
NOTICE = 'GitHub could not update this branch from its base.'


def api(method, path, **data):
    url = os.environ['GITHUB_GRAPHQL_URL'] if path == 'graphql' else (
        f"{os.environ['GITHUB_API_URL']}/repos/{os.environ['GITHUB_REPOSITORY']}/{path}")
    headers = {'Authorization': 'Bearer ' + os.environ['QUEUE_TOKEN'], 'Content-Type': 'application/json'}
    request = Request(url, method=method, headers=headers, data=json.dumps(data).encode() if data else None)
    with urlopen(request, timeout=30) as response:
        return json.load(response)


def open_pulls(repo, request, *, base=None, parent=None):
    owner, name = repo.split('/')
    variables = dict(owner=owner, name=name, stack=bool(parent), base=base,
                     since=parent['merged_at'] if parent else None, after=None)
    while True:
        result = request('POST', 'graphql', query=OPEN_PULLS, variables=variables)
        if result.get('errors'):
            raise RuntimeError(result['errors'])
        page = result['data']['repository']['pullRequests']
        yield from page['nodes']
        if not page['pageInfo']['hasNextPage']:
            return
        variables['after'] = page['pageInfo']['endCursor']


def merge_paths(base, head, env):
    result = subprocess.run(['git', 'merge-tree', '--write-tree', '--name-only', '-z', base, head],
                            env=env, stdout=subprocess.PIPE)
    if result.returncode == 0:
        return []
    if result.returncode != 1:
        result.check_returncode()
    files = result.stdout.split(b'\0\0', 1)[0].split(b'\0')[1:]
    return [path.decode('utf-8', 'replace') for path in files]


def git_env():
    auth = b64encode(('x-access-token:' + os.environ['QUEUE_TOKEN']).encode()).decode()
    return dict(os.environ, GIT_CONFIG_COUNT='1', GIT_CONFIG_KEY_0=f"http.{os.environ['GITHUB_SERVER_URL']}/.extraheader",
                GIT_CONFIG_VALUE_0='Authorization: Basic ' + auth, GIT_LFS_SKIP_SMUDGE='1')


def conflicts(pr):
    base, head = pr['base']['sha'], pr['head']['sha']
    env = git_env()
    shallow = subprocess.check_output(['git', 'rev-parse', '--is-shallow-repository']).strip() == b'true'
    fetch = ['git', 'fetch', '--no-tags', '--filter=blob:none']
    if shallow:
        fetch.append('--unshallow')
    subprocess.run([*fetch, 'origin', base, head], env=env, check=True)
    return merge_paths(base, head, env)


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


def clear_conflict(number, request=api):
    pr = request('GET', f'pulls/{number}')
    if pr['mergeable'] or (pr['mergeable'] is None and not conflicts(pr)):
        request('DELETE', f'issues/{number}/labels/conflict')


def notify(pr, request):
    number = pr['number']
    if not any(item['name'] == 'conflict' for item in pr['labels']):
        label(number, request)
    files = conflicts(pr)
    if not files:
        raise RuntimeError(f'GitHub reported a conflict for #{number} but git found no conflicting files')
    paths = '\n'.join(escape(path) for path in files)
    body = (f'{NOTICE} Run `./omgui-dev task sync {number}`, resolve any conflicts and push the result.\n\n'
            f'Conflicting files:\n<pre>{paths}</pre>')
    comment_once(number, body, request)


def comment_once(number, body, request):
    path = f'issues/{number}/comments'
    page = 1
    while True:
        comments = request('GET', f'{path}?per_page=100&page={page}')
        for comment in comments:
            if comment['body'] == body:
                return
        if len(comments) < 100:
            break
        page += 1
    request('POST', path, body=body)


def update(pr, request):
    path = f"pulls/{pr['number']}"
    head = pr['headRefOid']
    for attempt in range(2):
        try:
            request('PUT', path + '/update-branch', expected_head_sha=head)
            return True
        except HTTPError as error:
            if error.code not in (409, 422):
                raise
            current = request('GET', path)
            if error.code == 422 and current['head']['sha'] != head and not attempt:
                head = current['head']['sha']
                continue
            if error.code == 409 or current['mergeable'] is False or 'conflict' in json.load(error)['message'].lower():
                notify(current, request)
                return False
            raise


def merge_branch(base, sha):
    branch = base['ref']
    if branch == 'main':
        raise ValueError('Only manual merges are allowed into main')
    ref = f'refs/heads/{branch}'
    remote = subprocess.check_output(['git', 'remote', 'get-url', 'origin'], text=True).strip()
    env = git_env()
    with TemporaryDirectory() as folder:
        def git(*args):
            return subprocess.check_output(['git', '-c', 'user.name=github-actions[bot]',
                                            '-c', 'user.email=41898282+github-actions[bot]@users.noreply.github.com',
                                            '-c', 'commit.gpgsign=false', *args], cwd=folder, env=env, text=True).strip()

        git('init', '--quiet', '--template=', '--initial-branch=stack')
        git('check-ref-format', ref)
        git('remote', 'add', 'origin', remote)
        git('fetch', '--no-tags', '--filter=blob:none', 'origin', f'{ref}:refs/remotes/origin/base', sha)
        if git('rev-parse', 'refs/remotes/origin/base') != base['sha']:
            return
        git('checkout', '--quiet', '--detach', 'refs/remotes/origin/base')
        git('merge', '--no-ff', '--no-edit', sha)
        git('push', 'origin', f'HEAD:{ref}')


def merge_verified(repo, run, request=api):
    if (run['event'] != 'pull_request' or run['conclusion'] != 'success' or
            run['path'] != '.github/workflows/ci.yml' or run['head_repository']['full_name'] != repo):
        return
    sha = run['head_sha']
    for link in run['pull_requests']:
        base = link['base']
        if base['ref'] == 'main' or link['head']['sha'] != sha:
            continue
        path = f"pulls/{link['number']}"
        pr = request('GET', path)
        if (pr['state'] != 'open' or pr['draft'] or pr['head']['sha'] != sha or
                (pr['head']['repo'] or {}).get('full_name') != repo or
                pr['base']['ref'] != base['ref'] or pr['base']['sha'] != base['sha'] or
                not any(item['name'] == 'automerge' for item in pr['labels'])):
            continue
        merge_branch(base, sha)


def retarget(parent, request=api):
    old, new = parent['head']['ref'], parent['base']['ref']
    for pr in open_pulls(parent['base']['repo']['full_name'], request, parent=parent):
        if pr['baseRefName'] != old and not (pr['baseRefName'] == new and pr['timelineItems']['nodes'] == [
                dict(previousRefName=old, currentRefName=new)]):
            continue
        if pr['baseRefName'] == old:
            request('PATCH', f"pulls/{pr['number']}", base=new)
        update(pr, request)


def behind(pr, base, request):
    return request('GET', f"compare/{base}...{pr['headRefOid']}?per_page=1")['behind_by'] > 0


def update_children(repo, event, request=api):
    branch = event['ref'].removeprefix('refs/heads/')
    if branch == 'main' or event['deleted']:
        return
    for pr in open_pulls(repo, request, base=branch):
        if not pr['isDraft'] and behind(pr, event['after'], request):
            update(pr, request)


def advance(repo, request=api):
    for pr in open_pulls(repo, request, base='main'):
        if pr['isDraft'] or pr['isCrossRepository']:
            continue
        if pr['mergeable'] == 'CONFLICTING':
            notify(request('GET', f"pulls/{pr['number']}"), request)
            continue
        if behind(pr, 'main', request) and update(pr, request):
            return


if __name__ == '__main__':
    if not os.getenv('QUEUE_TOKEN'):
        raise SystemExit('Set QUEUE_TOKEN to a fine-grained PAT for this repository only, '
                         'with Contents and Pull requests both set to Read and write.')
    event = json.loads(Path(os.environ['GITHUB_EVENT_PATH']).read_bytes())
    repo = os.environ['GITHUB_REPOSITORY']
    if sys.argv[1:] == ['advance']:
        advance(repo)
    elif os.environ['GITHUB_EVENT_NAME'] == 'workflow_run':
        merge_verified(repo, event['workflow_run'])
    elif os.environ['GITHUB_EVENT_NAME'] == 'push':
        update_children(repo, event)
    elif event['action'] == 'closed':
        retarget(event['pull_request'])
    elif event['action'] == 'synchronize':
        clear_conflict(event['number'])
