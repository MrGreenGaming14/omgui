import unittest
from urllib.error import HTTPError

import stacked


PARENT = dict(number=1, merged_at='2026-01-01T00:00:00Z', head={'ref': 'stack/one'},
              base={'ref': 'trunk', 'repo': {'full_name': 'owner/project'}})


def pull(number, base, prior=None):
    events = [] if prior is None else [dict(previousRefName=prior, currentRefName=base)]
    return dict(number=number, baseRefName=base, headRefOid=f'head-{number}', timelineItems=dict(nodes=events),
                autoMergeRequest={'enabledAt': '2026-01-01'}, isDraft=False, isCrossRepository=False, mergeable='MERGEABLE')


class GitHub:
    def __init__(self, pages, failures):
        self.pages = pages
        self.failures = failures
        self.calls = []
        self.comments = {}
        self.current = set()

    def __call__(self, method, path, **data):
        if path == 'graphql':
            index = int(data['variables']['after'] or 0)
            info = dict(hasNextPage=index + 1 < len(self.pages), endCursor=str(index + 1))
            base = data['variables']['base']
            nodes = [pr for pr in self.pages[index] if base is None or pr['baseRefName'] == base]
            return dict(data=dict(repository=dict(pullRequests=dict(nodes=nodes, pageInfo=info))))
        if method == 'GET' and path.startswith('issues/'):
            start = (int(path.split('&page=')[1]) - 1) * 100
            return self.comments.get(path.split('?')[0], [])[start:start + 100]
        if method == 'GET' and path.startswith('compare/'):
            comparison = path.removeprefix('compare/').split('?')[0]
            return dict(behind_by=0 if comparison in self.current else 1)
        if method == 'POST' and path.startswith('issues/'):
            self.comments.setdefault(path, []).append(data)
        self.calls.append((method, path, data))
        if path in self.failures:
            raise HTTPError(path, self.failures[path], 'request failed', {}, None)


class SerialQueue(unittest.TestCase):
    def test_advances_only_the_oldest_eligible_behind_pr_across_pages(self):
        github = GitHub([[pull(12, 'main') | dict(isDraft=True), pull(14, 'main') | dict(autoMergeRequest=None),
                          pull(15, 'main') | dict(isCrossRepository=True), pull(16, 'main')],
                         [pull(17, 'main') | dict(mergeable='UNKNOWN'), pull(18, 'main')]], {})
        github.current.add('main...head-16')
        stacked.advance('owner/project', github)
        self.assertEqual(github.calls, [('PUT', 'pulls/17/update-branch', {'expected_head_sha': 'head-17'})])

    def test_skips_conflicts_and_comments_once_even_on_a_later_page(self):
        github = GitHub([[pull(1, 'main') | dict(mergeable='CONFLICTING'), pull(2, 'main'), pull(3, 'main')]],
                        {'pulls/2/update-branch': 422})
        stacked.advance('owner/project', github)
        self.assertEqual(github.calls[-1], ('PUT', 'pulls/3/update-branch', {'expected_head_sha': 'head-3'}))
        github.current.add('main...head-3')
        github.comments['issues/1/comments'][:0] = [{'body': 'discussion'}] * 100
        stacked.advance('owner/project', github)
        self.assertEqual([path for method, path, _ in github.calls if method == 'POST'],
                         ['issues/1/comments', 'issues/2/comments'])


class StackedPullRequests(unittest.TestCase):
    def test_base_push_updates_only_non_draft_children_missing_that_commit(self):
        github = GitHub([[pull(2, 'stack/one'), pull(3, 'stack/two'), pull(4, 'stack/one') | dict(isDraft=True),
                          pull(5, 'stack/one'), pull(6, 'stack/one') | dict(autoMergeRequest=None)]], {})
        github.current.add('new...head-5')
        stacked.update_children('owner/project', dict(ref='refs/heads/stack/one', after='new', deleted=False), github)
        self.assertEqual(github.calls, [
            ('PUT', 'pulls/2/update-branch', {'expected_head_sha': 'head-2'}),
            ('PUT', 'pulls/6/update-branch', {'expected_head_sha': 'head-6'}),
        ])

    def test_main_and_deleted_branch_pushes_never_update_children(self):
        github = GitHub([[pull(1, 'main'), pull(2, 'stack/one')]], {})
        for branch, deleted in [('main', False), ('stack/one', True)]:
            stacked.update_children('owner/project', dict(ref=f'refs/heads/{branch}', after='new', deleted=deleted), github)
        self.assertEqual(github.calls, [])

    def test_three_deep_cascade_updates_once_per_pushed_commit_even_on_redelivery(self):
        chain = [pull(1, 'main'), pull(2, 'stack/1'), pull(3, 'stack/2')]
        github = GitHub([chain], {})
        for parent in (1, 2, 3):
            event = dict(ref=f'refs/heads/stack/{parent}', after=chain[parent - 1]['headRefOid'], deleted=False)
            stacked.update_children('owner/project', event, github)
            if parent < len(chain):
                child = chain[parent]
                child['headRefOid'] = f'merged-{parent + 1}'
                github.current.add(f"{event['after']}...{child['headRefOid']}")
            stacked.update_children('owner/project', event, github)
        self.assertEqual(github.calls, [
            ('PUT', 'pulls/2/update-branch', {'expected_head_sha': 'head-2'}),
            ('PUT', 'pulls/3/update-branch', {'expected_head_sha': 'head-3'}),
        ])

    def test_updates_direct_children_including_automatic_base_changes_after_branch_deletion(self):
        github = GitHub([[pull(2, 'stack/one'), pull(3, 'stack/two')],
                         [pull(4, 'trunk', 'stack/one'), pull(5, 'trunk', 'other'), pull(6, 'trunk')]], {})
        stacked.retarget(PARENT, github)
        self.assertEqual(github.calls, [
            ('PATCH', 'pulls/2', {'base': 'trunk'}),
            ('PUT', 'pulls/2/update-branch', {'expected_head_sha': 'head-2'}),
            ('PUT', 'pulls/4/update-branch', {'expected_head_sha': 'head-4'}),
        ])

    def test_conflicts_notify_the_affected_pr_without_blocking_siblings(self):
        for status in (409, 422):
            github = GitHub([[pull(2, 'stack/one'), pull(3, 'stack/one')]], {'pulls/2/update-branch': status})
            stacked.retarget(PARENT, github)
            method, path, data = github.calls[2]
            self.assertEqual((method, path), ('POST', 'issues/2/comments'))
            self.assertIn('resolve any conflicts', data['body'])
            self.assertEqual(github.calls[-1], ('PUT', 'pulls/3/update-branch', {'expected_head_sha': 'head-3'}))

    def test_api_failures_are_not_reported_as_conflicts(self):
        github = GitHub([[pull(2, 'stack/one')]], {'pulls/2/update-branch': 403})
        with self.assertRaises(HTTPError):
            stacked.retarget(PARENT, github)
