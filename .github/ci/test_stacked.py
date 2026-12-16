from contextlib import chdir, contextmanager
from copy import deepcopy
from io import BytesIO
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
from urllib.error import HTTPError
from urllib.parse import parse_qs

import stacked

REPO = 'owner/project'
MERGE = 'a' * 40


def pull(number, base='main', head=None, *, draft=False, labels=(), repo=REPO, retired=False):
    return dict(number=number, state='closed' if retired else 'open', merged_at='today' if retired else None,
                draft=draft, mergeable=True, labels=[dict(name=name) for name in labels],
                base=dict(ref=base, sha='possibly-stale'),
                head=dict(ref=head or f'task/{number}', sha=f'h{number}', repo={'full_name': repo}))


def error(status, message='failure'):
    return HTTPError('url', status, message, {}, BytesIO(json.dumps(dict(message=message)).encode()))


class GitHub:
    def __init__(self, *pulls):
        self.prs = {p['number']: p for p in pulls}
        self.refs = {p['base']['ref']: 'live' for p in pulls}
        self.refs['main'] = 'main-tip'
        self.current = set()
        self.writes = []
        self.comments = {}
        self.labels = set()
        self.failures = {}
        self.run = dict(id=7, event='pull_request', conclusion='success', head_repository=dict(full_name=REPO),
                        path='.github/workflows/ci.yml', run_attempt=1, head_sha='h1', display_title=f'CI #1 {MERGE} parent')
        self.latest = dict(self.run)
        self.tested = dict(parents=[dict(sha='live'), dict(sha='h1')], tree={'sha': 'tree'})

    def __call__(self, method, path, **body):
        return deepcopy(self.request(method, path, body))

    def request(self, method, path, body):
        path, _, query = path.partition('?')
        params = parse_qs(query)
        start = (int(params.get('page', [1])[0]) - 1) * 100
        if method != 'GET':
            self.writes.append((method, path, body))
        if path == 'pulls':
            prs = list(self.prs.values())
            if 'head' in params:
                prs = [p for p in reversed(prs) if 'owner:' + p['head']['ref'] == params['head'][0]]
            else:
                prs = [p for p in prs if p['state'] == 'open']
            return prs[start:start + 100]
        if path.startswith('git/ref/heads/'):
            branch = path.removeprefix('git/ref/heads/')
            if branch not in self.refs:
                raise error(404)
            return dict(object=dict(sha=self.refs[branch]))
        if path.startswith('compare/'):
            return dict(behind_by=int(path[8:] not in self.current))
        if path == 'actions/workflows/ci.yml/runs':
            return dict(workflow_runs=[self.run])
        if path == 'actions/runs/7':
            return self.latest
        if path == f'git/commits/{MERGE}':
            return self.tested
        if path == 'labels/conflict':
            if 'conflict' not in self.labels:
                raise error(404)
            return dict(name='conflict')
        if path == 'labels':
            self.labels.add(body['name'])
            return body
        number = int(path.split('/')[1])
        pr = self.prs[number]
        if path == f'pulls/{number}':
            if method == 'PATCH':
                pr['base']['ref'] = body['base']
            return pr
        if path.endswith('/update-branch'):
            if self.failures.get(number):
                status, message, moved = self.failures[number].pop(0)
                if moved:
                    pr['head']['sha'] = moved
                raise error(status, message)
            self.current.add(f"{self.refs[pr['base']['ref']]}...{pr['head']['sha']}")
            return dict(message='scheduled')
        if path.endswith('/comments'):
            comments = self.comments.setdefault(number, [])
            if method == 'POST':
                comments.append(body)
            return comments[start:start + 100]
        if path.endswith('/labels'):
            pr['labels'].append(dict(name=body['labels'][0]))
            return pr['labels']
        if path.endswith('/labels/conflict'):
            pr['labels'].remove(dict(name='conflict'))
            return pr['labels']
        raise AssertionError((method, path, body))

    def updates(self):
        return [data['expected_head_sha'] for method, _, data in self.writes if method == 'PUT']


class Queue(unittest.TestCase):
    def test_missing_or_unrestricted_environment_fails_closed(self):
        def missing(method, path):
            raise error(404)
        with self.assertRaises(HTTPError):
            stacked.require_environment(missing)
        for rules in [[], [('tag', 'main')], [('branch', '*')], [('branch', 'main'), ('branch', 'other')]]:
            def request(method, path):
                if path == 'environments/queue':
                    return dict(deployment_branch_policy=dict(custom_branch_policies=True, protected_branches=False))
                return dict(total_count=len(rules), branch_policies=[dict(type=t, name=n) for t, n in rules])
            with self.assertRaises(RuntimeError):
                stacked.require_environment(request)

    def test_oldest_eligible_main_child_advances_even_after_a_failed_predecessor(self):
        github = GitHub(pull(1, draft=True), pull(2, repo='fork/project'), pull(3), pull(4), pull(5))
        github.current.add('main-tip...h3')
        stacked.reconcile(REPO, github)
        self.assertEqual(github.updates(), ['h4'])
        github.run['conclusion'] = 'failure'
        stacked.reconcile(REPO, github)
        self.assertEqual(github.updates(), ['h4', 'h5'])

    def test_main_head_never_updated_and_main_is_never_a_retired_parent(self):
        github = GitHub(pull(1, 'staging', 'main'), pull(2, 'staging', 'main', retired=True),
                        pull(3, labels=['automerge']), pull(4, 'staging'))
        stacked.reconcile(REPO, github)
        self.assertEqual(github.updates(), ['h3', 'h4'])
        self.assertEqual(github.prs[3]['base']['ref'], 'main')
        self.assertFalse(any(method == 'PATCH' for method, _, _ in github.writes))

    def test_live_stack_refresh_cascades_once_per_new_tip_across_redelivery(self):
        github = GitHub(pull(1), pull(2, 'task/1'), pull(3, 'task/2'), pull(4, 'task/1', draft=True))
        github.current.update(['main-tip...h1', 'old...h2', 'live...h3'])
        stacked.reconcile(REPO, github)
        stacked.reconcile(REPO, github)
        self.assertEqual(github.updates(), ['h2'])
        github.refs['task/2'] = 'updated'
        stacked.reconcile(REPO, github)
        self.assertEqual(github.updates(), ['h2', 'h3'])

    def test_late_children_of_two_retired_parents_land_on_main_without_updating_forks(self):
        github = GitHub(pull(1, head='a', retired=True), pull(2, 'a', 'b', retired=True),
                        pull(3, 'b', 'main', repo='fork/project'), pull(4, 'b'), pull(5, 'b'))
        del github.refs['a']
        github.current.add('main-tip...h4')
        stacked.reconcile(REPO, github)
        self.assertEqual([github.prs[n]['base']['ref'] for n in (3, 4, 5)], ['main'] * 3)
        self.assertEqual(github.updates(), ['h5'])

    def test_fork_current_child_and_no_new_commits_do_not_block_siblings(self):
        github = GitHub(pull(1, 'stack', repo='other/project'), pull(2, 'stack'), pull(3, 'stack'), pull(4, 'stack'))
        github.current.add('live...h2')
        github.failures[3] = [(422, 'There are no new commits on the base branch', None)]
        stacked.reconcile(REPO, github)
        self.assertEqual(github.updates(), ['h3', 'h4'])
        self.assertFalse(github.labels)

    def test_stale_head_retries_once_and_other_validation_errors_are_not_conflicts(self):
        github = GitHub(pull(1))
        github.failures[1] = [(422, 'Head changed', 'fresh')]
        stacked.reconcile(REPO, github)
        self.assertEqual(github.updates(), ['h1', 'fresh'])
        github.current.clear()
        github.failures[1] = [(422, 'Branch is protected', None)]
        github.prs[2] = pull(2)
        with self.assertRaises(ExceptionGroup) as failure:
            stacked.reconcile(REPO, github)
        self.assertIsInstance(failure.exception.exceptions[0], HTTPError)
        self.assertEqual(github.updates()[-1], 'h2')
        self.assertFalse(github.labels)

    @patch.object(stacked, 'conflicts', lambda base, head: ['one.txt', 'two words.txt'])
    def test_conflicts_are_reported_once_and_clean_retarget_clears_the_label(self):
        for status in (409, 422):
            github = GitHub(pull(1, 'stack'), pull(2, 'stack'))
            github.prs[1]['mergeable'] = False
            github.comments[1] = [dict(body='discussion')] * 100
            github.failures[1] = [(status, 'Merge conflict', None)]
            stacked.reconcile(REPO, github)
            stacked.notify(github.prs[1], 'live', github)
            self.assertEqual(github.labels, {'conflict'})
            self.assertTrue(stacked.labeled(github.prs[1], 'conflict'))
            self.assertEqual(len(github.comments[1]), 101)
            self.assertIn('node tooling/omgui-dev.mjs task sync 1', github.comments[1][-1]['body'])
            self.assertIn('one.txt\ntwo words.txt', github.comments[1][-1]['body'])
            self.assertEqual(github.updates(), ['h1', 'h2'])
            github.prs[1]['base']['ref'] = 'main'
            github.prs[1]['mergeable'] = True
            stacked.reconcile(REPO, github)
            self.assertFalse(stacked.labeled(github.prs[1], 'conflict'))


class VerifiedMerge(unittest.TestCase):
    def setUp(self):
        self.github = GitHub(pull(1, 'parent', labels=['automerge']))
        self.pr = self.github.prs[1]
        self.github.current.add('live...h1')

    def test_main_moved_retargeted_deleted_or_retired_destinations_cannot_merge(self):
        with patch.object(stacked, 'Objects') as objects:
            for branch in ['main', 'other']:
                self.pr['base']['ref'] = branch
                stacked.merge_verified(REPO, self.pr, 'live', self.github)
            self.pr['base']['ref'] = 'parent'
            self.github.refs.clear()
            stacked.merge_verified(REPO, self.pr, 'live', self.github)
            self.github.refs['parent'] = 'moved'
            stacked.merge_verified(REPO, self.pr, 'live', self.github)
            self.github.refs['parent'] = 'live'
            self.github.prs[2] = pull(2, head='parent', retired=True)
            stacked.merge_verified(REPO, self.pr, 'live', self.github)
            objects.assert_not_called()

    def test_recheck_rejects_changed_heads_forks_drafts_closed_and_opt_out(self):
        snapshot = deepcopy(self.pr)
        with patch.object(stacked, 'Objects') as objects:
            for change in [dict(draft=True), dict(state='closed'), dict(labels=[]), dict(base={'ref': 'main'}),
                           dict(head=self.pr['head'] | dict(sha='changed')), dict(head=self.pr['head'] | dict(repo=None))]:
                self.github.prs[1] = snapshot | change
                stacked.merge_verified(REPO, snapshot, 'live', self.github)
            objects.assert_not_called()

    def test_run_associations_cannot_substitute_for_immutable_tested_parents_or_latest_attempt(self):
        self.github.run['pull_requests'] = [dict(number=1, base=dict(ref='parent', sha='live'), head=dict(sha='h1'))]
        for base, head in [('earlier', 'h1'), ('live', 'other')]:
            self.github.tested['parents'] = [dict(sha=base), dict(sha=head)]
            self.assertIsNone(stacked.verified(REPO, self.pr, 'live', self.github))
        self.github.tested['parents'] = [dict(sha='live'), dict(sha='h1')]
        for change in [dict(conclusion='failure'), dict(run_attempt=2), dict(head_sha='other'), dict(path='other.yml')]:
            self.github.latest = self.github.run | change
            self.assertIsNone(stacked.verified(REPO, self.pr, 'live', self.github))

    def test_already_green_pr_merges_when_labeled_and_ready(self):
        with patch.object(stacked, 'Objects') as objects:
            self.pr['draft'] = True
            stacked.reconcile(REPO, self.github)
            self.pr.update(draft=False, labels=[])
            stacked.reconcile(REPO, self.github)
            objects.assert_not_called()
            self.pr['labels'].append(dict(name='automerge'))
            stacked.reconcile(REPO, self.github)
            objects.return_value.publish.assert_called_once_with('parent', 'live', 'h1', 'tree')


def git(*args):
    return subprocess.check_output(['git', '-c', 'user.name=test', '-c', 'user.email=test@example.org',
                                    '-c', 'commit.gpgsign=false', *args], text=True).strip()


@contextmanager
def repository():
    with TemporaryDirectory() as root, chdir(root), patch.dict(os.environ, QUEUE_TOKEN='local-test', GITHUB_SERVER_URL='https://github.com'):
        git('init', '-q', '--initial-branch=main', '--template=')
        git('config', 'uploadpack.allowFilter', 'true')
        git('remote', 'add', 'origin', Path(root).as_uri())
        git('commit', '--allow-empty', '-qm', 'base')
        git('branch', 'stack/parent')
        git('switch', '-qc', 'child')
        Path('file').write_text('verified data')
        git('add', 'file')
        git('commit', '-qm', 'child')
        yield git('rev-parse', 'main'), git('rev-parse', 'child'), git('rev-parse', 'child^{tree}')


class RefSafety(unittest.TestCase):
    def test_verified_tree_two_parents_and_explicit_non_main_target(self):
        with repository() as refs, TemporaryDirectory() as folder:
            base, head, tree = refs
            objects = stacked.Objects(folder)
            with self.assertRaises(ValueError):
                objects.publish('main', base, head, tree)
            with self.assertRaises(RuntimeError):
                objects.publish('stack/parent', base, head, 'unverified')
            objects.publish('stack/parent', base, head, tree)
            self.assertEqual(git('rev-parse', 'main'), base)
            self.assertEqual(git('rev-parse', 'stack/parent^1'), base)
            self.assertEqual(git('rev-parse', 'stack/parent^2'), head)
            self.assertEqual(git('rev-parse', 'stack/parent^{tree}'), tree)

    def test_compare_and_swap_never_recreates_a_branch_deleted_after_fetch(self):
        with repository() as refs, TemporaryDirectory() as folder:
            base, head, tree = refs
            objects = stacked.Objects(folder)
            original = objects.git
            def race(*args):
                if args[0] == 'push':
                    git('branch', '-D', 'stack/parent')
                return original(*args)
            objects.git = race
            with self.assertRaises(subprocess.CalledProcessError):
                objects.publish('stack/parent', base, head, tree)
            self.assertEqual(git('branch', '--list', 'stack/parent'), '')
            self.assertEqual(git('rev-parse', 'main'), base)

    def test_conflicting_file_list_comes_from_bare_git_objects(self):
        with repository() as refs:
            _, head, _ = refs
            git('switch', '-q', 'stack/parent')
            Path('file').write_text('incompatible change')
            git('add', 'file')
            git('commit', '-qm', 'diverge')
            self.assertEqual(stacked.conflicts(git('rev-parse', 'HEAD'), head), ['file'])
