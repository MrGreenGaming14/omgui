from contextlib import chdir
from io import BytesIO
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
from urllib.error import HTTPError

import stacked


PARENT = dict(number=1, merged_at='2026-01-01T00:00:00Z', head={'ref': 'stack/one'},
              base={'ref': 'trunk', 'repo': {'full_name': 'owner/project'}})


def pull(number, base, prior=None):
    events = [] if prior is None else [dict(previousRefName=prior, currentRefName=base)]
    return dict(number=number, baseRefName=base, headRefOid=f'head-{number}', timelineItems=dict(nodes=events),
                isDraft=False, isCrossRepository=False, mergeable='MERGEABLE')


class GitHub:
    def __init__(self, pages, failures):
        self.pages = pages
        self.failures = failures
        self.calls = []
        self.comments = {}
        self.current = set()
        self.label_exists = False
        self.labeled = set()
        self.moved = {}
        self.mergeable = {}
        self.message = 'Merge conflict'

    def __call__(self, method, path, **data):
        if method == 'GET' and path.startswith('pulls/'):
            number = int(path.split('/')[1])
            pr = next(p for page in self.pages for p in page if p['number'] == number)
            return dict(number=number,
                        head={'sha': self.moved.get(number, pr['headRefOid'])}, base={'ref': pr['baseRefName']},
                        mergeable=self.mergeable.get(number), labels=[{'name': 'conflict'}] if number in self.labeled else [])
        if method == 'GET' and path == 'labels/conflict':
            if not self.label_exists:
                raise HTTPError(path, 404, 'missing', {}, None)
            return {'name': 'conflict'}
        if path == 'labels' and method == 'POST':
            self.label_exists = True
        if path.endswith('/labels') and method == 'POST':
            self.labeled.add(int(path.split('/')[1]))
        if path.endswith('/labels/conflict') and method == 'DELETE':
            self.labeled.remove(int(path.split('/')[1]))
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
        if method == 'POST' and path.endswith('/comments'):
            self.comments.setdefault(path, []).append(data)
        self.calls.append((method, path, data))
        if path in self.failures:
            if data.get('expected_head_sha') in self.moved.values():
                return
            response = BytesIO(json.dumps({'message': self.message}).encode())
            raise HTTPError(path, self.failures[path], 'request failed', {}, response)


class SerialQueue(unittest.TestCase):
    def test_advances_only_the_oldest_eligible_behind_pr_across_pages(self):
        github = GitHub([[pull(12, 'main') | dict(isDraft=True),
                          pull(15, 'main') | dict(isCrossRepository=True), pull(16, 'main')],
                         [pull(17, 'main') | dict(mergeable='UNKNOWN'), pull(18, 'main')]], {})
        github.current.add('main...head-16')
        stacked.advance('owner/project', github)
        self.assertEqual(github.calls, [('PUT', 'pulls/17/update-branch', {'expected_head_sha': 'head-17'})])

    @patch.object(stacked, 'conflicts', lambda pr: ['overlap.txt'])
    def test_skips_conflicts_and_comments_once_even_on_a_later_page(self):
        github = GitHub([[pull(1, 'main') | dict(mergeable='CONFLICTING'), pull(2, 'main'), pull(3, 'main')]],
                        {'pulls/2/update-branch': 422})
        stacked.advance('owner/project', github)
        self.assertEqual(github.calls[-1], ('PUT', 'pulls/3/update-branch', {'expected_head_sha': 'head-3'}))
        github.current.add('main...head-3')
        github.comments['issues/1/comments'][:0] = [{'body': 'discussion'}] * 100
        stacked.advance('owner/project', github)
        self.assertEqual([path for method, path, _ in github.calls if method == 'POST' and path.endswith('/comments')],
                         ['issues/1/comments', 'issues/2/comments'])


class StackedPullRequests(unittest.TestCase):
    def test_only_successful_opted_in_matching_non_main_heads_can_merge(self):
        base = {'ref': 'topic', 'sha': 'base'}
        head = {'sha': 'verified', 'repo': {'full_name': 'owner/project'}}
        pr = dict(state='open', draft=False, head=head, base=base, labels=[{'name': 'automerge'}])
        run = dict(event='pull_request', conclusion='success', path='.github/workflows/ci.yml',
                   head_repository=head['repo'], head_sha='verified', pull_requests=[dict(number=2, base=base, head=head)])
        merges = []
        with patch.object(stacked, 'merge_branch', lambda target, sha: merges.append((target['ref'], sha))):
            for change in [dict(state='closed'), dict(draft=True), dict(labels=[]), dict(head=head | dict(sha='newer')),
                           dict(head=head | dict(repo=None)), dict(base=base | dict(ref='main')),
                           dict(base=base | dict(sha='moved'))]:
                stacked.merge_verified('owner/project', run, lambda method, path: pr | change)
            for change in [dict(conclusion='failure'), dict(event='push'), dict(head_sha='other'),
                           dict(path='.github/workflows/other.yml'), dict(head_repository={'full_name': 'fork'})]:
                stacked.merge_verified('owner/project', run | change, lambda method, path: pr)
            base['ref'] = 'main'
            stacked.merge_verified('owner/project', run, lambda method, path: pr)
            self.assertEqual(merges, [])
            base['ref'] = 'topic'
            stacked.merge_verified('owner/project', run, lambda method, path: pr)
            self.assertEqual(merges, [('topic', 'verified')])

    def test_retarget_after_read_cannot_redirect_a_verified_merge_into_main(self):
        with TemporaryDirectory() as root, chdir(root), patch.dict(os.environ, QUEUE_TOKEN='local-test', GITHUB_SERVER_URL='https://github.com'):
            def git(*args):
                return subprocess.check_output(['git', '-c', 'user.name=test', '-c', 'user.email=test@example.org',
                                                '-c', 'commit.gpgsign=false', *args], text=True).strip()

            git('init', '-q', '--initial-branch=main', '--template=')
            git('commit', '--allow-empty', '-qm', 'base')
            base = {'ref': 'stack/parent', 'sha': git('rev-parse', 'HEAD')}
            git('branch', base['ref'])
            git('switch', '-qc', 'child')
            git('commit', '--allow-empty', '-qm', 'child')
            head = {'sha': git('rev-parse', 'HEAD'), 'repo': {'full_name': 'owner/project'}}
            git('config', 'uploadpack.allowFilter', 'true')
            git('remote', 'add', 'origin', Path(root).as_uri())
            run = dict(event='pull_request', conclusion='success', path='.github/workflows/ci.yml',
                       head_repository=head['repo'], head_sha=head['sha'], pull_requests=[dict(number=2, base=base, head=head)])
            live = dict(state='open', draft=False, head=head, base=base, labels=[{'name': 'automerge'}])

            def read_then_retarget(method, path):
                snapshot = live.copy()
                live['base'] = dict(ref='main', sha=base['sha'])
                return snapshot

            stacked.merge_verified('owner/project', run, read_then_retarget)
            self.assertEqual(git('rev-parse', live['base']['ref']), base['sha'])
            self.assertEqual(git('rev-parse', 'stack/parent^1'), base['sha'])
            self.assertEqual(git('rev-parse', 'stack/parent^2'), head['sha'])

    def test_base_push_updates_only_non_draft_children_missing_that_commit(self):
        github = GitHub([[pull(2, 'stack/one'), pull(3, 'stack/two'), pull(4, 'stack/one') | dict(isDraft=True),
                          pull(5, 'stack/one'), pull(6, 'stack/one')]], {})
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

    @patch.object(stacked, 'conflicts', lambda pr: ['desktop/a b.ts', 'netd/main.go'])
    def test_conflicts_notify_the_affected_pr_without_blocking_siblings(self):
        for status in (409, 422):
            github = GitHub([[pull(2, 'stack/one'), pull(3, 'stack/one')]], {'pulls/2/update-branch': status})
            stacked.retarget(PARENT, github)
            self.assertTrue(github.label_exists)
            self.assertEqual(github.labeled, {2})
            body = github.comments['issues/2/comments'][0]['body']
            self.assertIn('./omgui-dev task sync 2', body)
            self.assertIn('desktop/a b.ts', body)
            self.assertIn('netd/main.go', body)
            self.assertEqual(github.calls[-1], ('PUT', 'pulls/3/update-branch', {'expected_head_sha': 'head-3'}))

    def test_stale_head_retries_with_new_sha_without_labeling(self):
        pr = pull(2, 'stack/one')
        github = GitHub([[pr]], {'pulls/2/update-branch': 422})
        github.moved[2] = 'fresh'
        github.message = 'Head branch was modified'
        self.assertTrue(stacked.update(pr, github))
        self.assertEqual(github.calls, [
            ('PUT', 'pulls/2/update-branch', {'expected_head_sha': 'head-2'}),
            ('PUT', 'pulls/2/update-branch', {'expected_head_sha': 'fresh'}),
        ])

    def test_validation_failure_is_not_a_merge_conflict(self):
        pr = pull(2, 'stack/one')
        github = GitHub([[pr]], {'pulls/2/update-branch': 422})
        github.message = 'Branch is protected'
        with self.assertRaises(HTTPError):
            stacked.update(pr, github)
        self.assertFalse(github.labeled)
        self.assertFalse(github.comments)

    def test_synchronize_removes_conflict_only_once_resolved(self):
        github = GitHub([[pull(2, 'stack/one')]], {})
        github.labeled.add(2)
        github.mergeable[2] = False
        stacked.clear_conflict(2, github)
        self.assertEqual(github.labeled, {2})
        github.mergeable[2] = True
        stacked.clear_conflict(2, github)
        self.assertFalse(github.labeled)

    def test_conflict_paths_from_a_shallow_workflow_checkout(self):
        with TemporaryDirectory() as root, chdir(root):
            def git(*args):
                return subprocess.check_output(['git', '-c', 'user.name=test', '-c', 'user.email=test@example.org',
                                                '-c', 'commit.gpgsign=false', *args], text=True).strip()

            git('init', '-q', '--initial-branch=main', '--template=')
            def commit(value):
                for file in ['one.txt', 'two words.txt']:
                    Path(file).write_text(value)
                git('add', '.')
                git('commit', '-qm', value)
                return git('rev-parse', 'HEAD')

            start = commit('initial')
            base = commit('base')
            git('switch', '-qc', 'child', start)
            head = commit('head')
            git('config', 'uploadpack.allowFilter', 'true')
            git('clone', '-q', '--depth=1', '--branch=main', Path(root).as_uri(), 'checkout')
            with chdir('checkout'), patch.dict(os.environ, QUEUE_TOKEN='local-test', GITHUB_SERVER_URL='https://github.com'):
                paths = stacked.conflicts(dict(base={'sha': base}, head={'sha': head}))
                self.assertEqual(paths, ['one.txt', 'two words.txt'])

    def test_api_failures_are_not_reported_as_conflicts(self):
        github = GitHub([[pull(2, 'stack/one')]], {'pulls/2/update-branch': 403})
        with self.assertRaises(HTTPError):
            stacked.retarget(PARENT, github)
