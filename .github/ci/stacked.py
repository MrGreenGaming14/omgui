import json
import os
from pathlib import Path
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
        autoMergeRequest @skip(if: $stack) { enabledAt }
        mergeable @skip(if: $stack)
        timelineItems(last: 1, itemTypes: [BASE_REF_CHANGED_EVENT], since: $since) @include(if: $stack) {
          nodes { ... on BaseRefChangedEvent { previousRefName currentRefName } }
        }
      }
    }
  }
}
'''
NOTICE = ('GitHub could not update this branch from its base. Merge the latest base locally, '
          'resolve any conflicts and push the result.')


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


def notify(number, request):
    path = f'issues/{number}/comments'
    page = 1
    while True:
        comments = request('GET', f'{path}?per_page=100&page={page}')
        if any(comment['body'] == NOTICE for comment in comments):
            return
        if len(comments) < 100:
            break
        page += 1
    request('POST', path, body=NOTICE)


def update(pr, request):
    number = pr['number']
    try:
        request('PUT', f'pulls/{number}/update-branch', expected_head_sha=pr['headRefOid'])
    except HTTPError as error:
        if error.code not in (409, 422):
            raise
        notify(number, request)
        return False
    return True


def retarget(parent, request=api):
    old, new = parent['head']['ref'], parent['base']['ref']
    for pr in open_pulls(parent['base']['repo']['full_name'], request, parent=parent):
        if pr['baseRefName'] == old:
            request('PATCH', f"pulls/{pr['number']}", base=new)
        elif pr['baseRefName'] != new or pr['timelineItems']['nodes'] != [dict(previousRefName=old, currentRefName=new)]:
            continue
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
        if pr['isDraft'] or pr['isCrossRepository'] or not pr['autoMergeRequest']:
            continue
        if pr['mergeable'] == 'CONFLICTING':
            notify(pr['number'], request)
            continue
        if behind(pr, 'main', request) and update(pr, request):
            return


if __name__ == '__main__':
    if not os.getenv('QUEUE_TOKEN'):
        raise SystemExit('Set QUEUE_TOKEN to a fine-grained PAT for this repository only, '
                         'with Contents and Pull requests both set to Read and write.')
    event = json.loads(Path(os.environ['GITHUB_EVENT_PATH']).read_bytes())
    repo = os.environ['GITHUB_REPOSITORY']
    if os.environ['GITHUB_EVENT_NAME'] == 'pull_request' and event['action'] == 'closed':
        retarget(event['pull_request'])
    elif os.environ['GITHUB_EVENT_NAME'] == 'push' and event['ref'] != 'refs/heads/main':
        update_children(repo, event)
    else:
        advance(repo)
