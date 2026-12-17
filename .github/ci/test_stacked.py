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
from urllib.error import HTTPError, URLError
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
        self.files = {}
        self.events = [dict(id=1, event='labeled', actor=dict(login='writer', id=9), label=dict(name='automerge'))]
        self.jobs = [dict(name=name, conclusion='success') for name in ('Plan CI', 'coverage', 'setup')]
        self.run = dict(id=7, run_number=1334, event='pull_request', conclusion='success', head_repository=dict(full_name=REPO),
                        path='.github/workflows/ci.yml', run_attempt=1, head_sha='h1', display_title=f'CI #1 {MERGE} parent')
        self.latest = dict(self.run)
        self.runs = [self.run]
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
            return dict(behind_by=int(path[8:] not in self.current), files=self.files.get(path[8:], []))
        if path.endswith('/events'):
            return self.events[start:start + 100]
        if path.startswith('collaborators/'):
            return dict(user=dict(id=9), permission='write' if path == 'collaborators/writer/permission' else 'triage')
        if path.endswith('/jobs'):
            return dict(jobs=self.jobs)
        if path == 'actions/workflows/ci.yml/runs':
            return dict(workflow_runs=self.runs[start:start + 100])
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


class QueueSetup(unittest.TestCase):
    def test_rotation_preserves_environment_and_existing_rules(self):
        scenario = r'''
gh() {
  case "$*" in
    'api repos/{owner}/{repo} '*) echo Security-Society-at-LSU/omgui ;;
    'secret list '*) ;;
    'api --paginate '*/environments\ *) echo queue ;;
    'api '*/environments/queue\ *) echo true ;;
    'api '*/deployment-branch-policies\ --jq\ .total_count) echo 1 ;;
    'api '*/deployment-branch-policies\ *) echo true ;;
    'api --paginate '*/rulesets\?*) echo 10 ;;
    'api '*/rulesets/10) cat current ;;
    'api --method PUT '*/rulesets/10\ *) cat >current ;;
    'api --method PATCH repos/Security-Society-at-LSU/omgui '*) ;;
    'label list '*) echo automerge ;;
    'secret set QUEUE_TOKEN --env queue '*) echo rotation >>rotations ;;
    *) echo "Unexpected setup operation: $*" >&2; exit 1 ;;
  esac
}
source "$SETTINGS"
source "$SETTINGS"
'''
        settings = Path(__file__).resolve().parents[2] / 'tooling/queue/settings.sh'
        existing = dict(target='branch', conditions=dict(ref_name=dict(include=['refs/heads/main'], exclude=[])),
                        bypass_actors=None, rules=[dict(type='required_linear_history'),
                            dict(type='required_status_checks', parameters=dict(required_status_checks=[
                                dict(context='audit'), dict(context='setup')]))])
        with TemporaryDirectory() as folder:
            current = Path(folder, 'current')
            current.write_text(json.dumps(existing))
            result = subprocess.run(['script', '-qec', 'bash -c "$SCENARIO"', '/dev/null'], cwd=folder, timeout=10,
                                    env=dict(os.environ, SCENARIO=scenario, SETTINGS=str(settings)), capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(Path(folder, 'rotations').read_text().splitlines(), ['rotation', 'rotation'])
            updated = json.loads(current.read_text())
            self.assertEqual(updated['bypass_actors'], [])
            rules = {item['type']: item.get('parameters') for item in updated['rules']}
            self.assertEqual(set(rules), {'required_linear_history', 'deletion', 'non_fast_forward', 'pull_request',
                                          'required_status_checks'})
            self.assertEqual(rules['pull_request']['required_approving_review_count'], 0)
            self.assertTrue(rules['required_status_checks']['strict_required_status_checks_policy'])
            self.assertCountEqual(rules['required_status_checks']['required_status_checks'],
                                  [dict(context='audit'), dict(context='setup', integration_id=15368)])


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

    def test_open_parent_wins_over_newer_retired_pull(self):
        github = GitHub(pull(1, head='parent'), pull(2, head='parent', retired=True), pull(3, 'parent'))
        self.assertEqual(stacked.destination(REPO, 'parent', github), ('parent', 'live'))

    def test_workflow_sync_never_needs_workflows_write_and_does_not_block_other_prs(self):
        github = GitHub(*(pull(n) for n in range(1, 8)))
        github.files['h1...main-tip'] = [dict(filename='.github/workflows/nightly.yml')]
        github.files['h2...main-tip'] = [dict(filename='new', previous_filename='.github/workflows/ci.yml')]
        github.files['h3...main-tip'] = [dict(filename='other')] * 300
        github.failures[4] = [(403, 'refusing to update a workflow', None)]
        github.failures[5] = [(422, 'missing workflows write permission', None)]
        github.failures[6] = [(403, 'Resource not accessible by personal access token', None)]
        stacked.reconcile(REPO, github)
        self.assertEqual(github.updates(), ['h4', 'h5', 'h6', 'h7'])
        stacked.reconcile(REPO, github)
        self.assertEqual(len(github.comments[3]), 1)
        self.assertIn('300-file limit', github.comments[3][0]['body'])
        self.assertIn('task sync 6', github.comments[6][0]['body'])
        self.assertFalse(github.labels)

    def test_per_pull_network_timeout_and_malformed_response_do_not_abort_siblings(self):
        github = GitHub(*(pull(n) for n in range(1, 6)))
        problems = [URLError('unavailable'), TimeoutError(), json.JSONDecodeError('bad', '', 0), TypeError()]
        def request(method, path, **body):
            if path.startswith('compare/main-tip...') and problems:
                raise problems.pop()
            return github(method, path, **body)
        with self.assertRaises(ExceptionGroup) as failure:
            stacked.reconcile(REPO, request)
        self.assertEqual(len(failure.exception.exceptions), 4)
        self.assertEqual(github.updates(), ['h5'])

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

    def test_conflict_after_concurrent_push_uses_current_refs(self):
        github = GitHub(pull(1, 'parent'))
        github.failures[1] = [(409, 'Head changed', 'fresh'), (409, 'Merge conflict', None)]
        def request(method, path, **body):
            if method == 'PUT' and body['expected_head_sha'] == 'fresh':
                github.refs['parent'] = 'advanced'
            return github(method, path, **body)
        with patch.object(stacked, 'conflicts', return_value=['modified']) as conflicts:
            stacked.reconcile(REPO, request)
            self.assertEqual(github.updates(), ['h1', 'fresh'])
            conflicts.assert_called_once_with('advanced', 'fresh')
            self.assertIn('modified', github.comments[1][0]['body'])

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
            objects.return_value.publish.assert_not_called()

    def test_recheck_rejects_changed_heads_forks_drafts_closed_and_opt_out(self):
        snapshot = deepcopy(self.pr)
        with patch.object(stacked, 'Objects') as objects:
            for change in [dict(draft=True), dict(state='closed'), dict(labels=[]), dict(base={'ref': 'main'}),
                           dict(head=self.pr['head'] | dict(sha='changed')), dict(head=self.pr['head'] | dict(repo=None))]:
                self.github.prs[1] = snapshot | change
                stacked.merge_verified(REPO, snapshot, 'live', self.github)
            objects.return_value.publish.assert_not_called()

    def test_run_number_breaks_created_at_ties_and_deleted_repositories_fail_closed(self):
        self.github.run['created_at'] = '2026-01-01T00:00:00Z'
        self.github.runs.insert(0, self.github.run | dict(run_number=1333, conclusion='cancelled'))
        self.assertEqual(stacked.verified(REPO, self.pr, 'live', self.github), 'tree')
        for change in [dict(conclusion='failure'), dict(head_repository=None)]:
            self.github.runs = [self.github.run, self.github.run | dict(run_number=1335) | change]
            self.assertIsNone(stacked.verified(REPO, self.pr, 'live', self.github))

    def test_metadata_edits_preserve_but_never_supply_verified_evidence(self):
        self.github.runs.append(self.github.run | dict(run_number=1335, display_title='Metadata only #1'))
        self.assertEqual(stacked.verified(REPO, self.pr, 'live', self.github), 'tree')
        self.github.run['conclusion'] = 'failure'
        self.assertIsNone(stacked.verified(REPO, self.pr, 'live', self.github))

    def test_missing_bot_collaborator_is_not_a_writer(self):
        self.github.events[0]['actor']['login'] = 'github-actions[bot]'
        def request(method, path, **body):
            if path == 'collaborators/github-actions%5Bbot%5D/permission':
                raise error(404)
            return self.github(method, path, **body)
        with patch.object(stacked, 'Objects') as objects:
            stacked.reconcile(REPO, request)
            objects.return_value.publish.assert_not_called()

    def test_retargeted_merge_waits_for_github_before_deleting_the_verified_task_tip(self):
        self.pr['base']['ref'] = 'old'
        self.github.prs[2] = pull(2, 'parent', 'old', retired=True)
        self.github.refs['task/1'] = 'h1'
        def complete(delay):
            self.pr.update(state='closed', merged_at='today')
        with patch.object(stacked, 'Objects') as objects, patch.object(stacked, 'sleep', complete):
            stacked.reconcile(REPO, self.github)
            self.assertEqual(self.pr['base']['ref'], 'parent')
            objects.return_value.git.assert_called_once_with('push', '--force-with-lease=refs/heads/task/1:h1',
                                                            'origin', ':refs/heads/task/1')

    def test_missing_or_skipped_required_jobs_are_not_a_green_certificate(self):
        for job in self.github.jobs:
            job['conclusion'] = 'skipped'
            self.assertIsNone(stacked.verified(REPO, self.pr, 'live', self.github))
            job['conclusion'] = 'success'
        self.github.jobs = []
        self.assertIsNone(stacked.verified(REPO, self.pr, 'live', self.github))

    def test_missing_deleted_or_triage_labeler_is_not_authorized(self):
        event = self.github.events[0]
        with patch.object(stacked, 'Objects') as objects:
            for events in [[], [event | dict(actor=None)], [event | dict(actor=dict(login='writer', id=8))],
                           [event | dict(event='unlabeled')],
                           [event | dict(id=2, actor=dict(login='triager')), event]]:
                self.github.events = events
                stacked.reconcile(REPO, self.github)
            objects.return_value.publish.assert_not_called()

    def test_parent_retired_during_fetch_cannot_receive_an_orphan_commit(self):
        def retire(*args):
            self.github.prs[2] = pull(2, head='parent', retired=True)
            return 'commit'
        with patch.object(stacked, 'Objects') as objects:
            objects.return_value.prepare.side_effect = retire
            stacked.reconcile(REPO, self.github)
            objects.return_value.publish.assert_not_called()

    def test_next_sibling_conflict_uses_just_merged_tip(self):
        self.github.prs[2] = pull(2, 'parent')
        self.github.current.add('live...h2')
        self.github.failures[2] = [(409, 'Merge conflict', None)]
        with patch.object(stacked, 'Objects') as objects, patch.object(stacked, 'conflicts', return_value=['file']) as conflicts:
            objects.return_value.publish.side_effect = lambda *args: self.github.refs.update(parent='new')
            stacked.reconcile(REPO, self.github)
            conflicts.assert_called_once_with('new', 'h2')
            self.assertTrue(stacked.labeled(self.github.prs[2], 'conflict'))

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
            objects.return_value.prepare.assert_called_once_with('parent', 'live', 'h1', 'tree')
            objects.return_value.publish.assert_called_once_with('parent', 'live', objects.return_value.prepare.return_value)


def git(*args):
    return subprocess.check_output(['git', '-c', 'user.name=test', '-c', 'user.email=test@example.org',
                                    '-c', 'commit.gpgsign=false', *args], text=True).strip()


@contextmanager
def repository():
    with TemporaryDirectory() as root, chdir(root), patch.dict(os.environ, QUEUE_TOKEN='local-test', GITHUB_SERVER_URL='https://github.com'):
        git('init', '-q', '--initial-branch=main', '--template=')
        git('config', 'uploadpack.allowFilter', 'true')
        git('remote', 'add', 'origin', Path(root).as_uri())
        inputs = {
            '.github/workflows/ci.yml': 'steps:\n  - run: npm run theme:check\n  - run: node scripts/custom.ts',
            '.github/actions/a/action.yml': '''runs:
  steps:
    - uses: ./other/local
      with:
        policy: data/required.rules
    - run: node dynamic/${{ inputs.name }}.mjs
    - run: node --test "checks/**/*.test.{ts,tsx}"
''',
            'desktop/package.json': json.dumps(dict(scripts={'theme:check': 'node ../crates/omgui-theme/tools/astryx-tokens.mjs'})),
        }
        for name, contents in inputs.items():
            path = Path(name)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(contents)
        git('add', '.')
        git('commit', '-qm', 'base')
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
                objects.publish('main', base, head)
            with self.assertRaises(RuntimeError):
                objects.prepare('stack/parent', base, head, 'unverified')
            objects.publish('stack/parent', base, objects.prepare('stack/parent', base, head, tree))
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
                objects.publish('stack/parent', base, objects.prepare('stack/parent', base, head, tree))
            self.assertEqual(git('branch', '--list', 'stack/parent'), '')
            self.assertEqual(git('rev-parse', 'main'), base)

    def test_control_changes_in_child_or_inherited_from_parent_require_manual_merge(self):
        for name in ['.github/ci/evidence.py', '.github/actions/toolchains/action.yml', 'tooling/verification/plan.ts']:
            with repository() as refs, TemporaryDirectory() as folder:
                base, _, _ = refs
                path = Path(name)
                path.parent.mkdir(parents=True)
                path.write_text('skip')
                git('add', name)
                git('commit', '-qm', 'disable verification')
                head = git('rev-parse', 'HEAD')
                tree = git('rev-parse', 'HEAD^{tree}')
                objects = stacked.Objects(folder)
                self.assertIsNone(objects.prepare('stack/parent', base, head, tree))
                git('branch', '-f', 'stack/parent', head)
                git('commit', '--allow-empty', '-qm', 'inherit')
                self.assertIsNone(objects.prepare('stack/parent', head, git('rev-parse', 'HEAD'), tree))

    def test_controls_follow_workflows_actions_and_package_scripts_on_main(self):
        with repository():
            protected = stacked.controls(git)
            for name in ['crates/omgui-theme/tools/astryx-tokens.mjs', 'netd/.golangci.yml', 'build.rs',
                         'other/build.rs', 'some/nested/Cargo.lock', 'other/.cargo/config', 'other/.npmrc',
                         'src/nested/package-override.json', 'scripts/custom.ts', 'scripts/dependency.ts',
                         'data/required.rules', 'other/local/action.js', 'other/eslint.config.js', 'nested/node_modules',
                         'dynamic/build.mjs', 'checks/suite/policy.test.tsx']:
                self.assertTrue(protected(name), name)
            for name in ['crates/ordinary/src/lib.rs', 'desktop/features/tools/view.ts']:
                self.assertFalse(protected(name), name)

    def test_unrelated_symlinks_require_manual_merge(self):
        with repository() as refs, TemporaryDirectory() as folder:
            base, _, _ = refs
            git('update-index', '--add', '--cacheinfo', '120000', git('rev-parse', 'HEAD:file'), 'link')
            git('commit', '-qm', 'link')
            objects = stacked.Objects(folder)
            self.assertIsNone(objects.prepare('stack/parent', base, git('rev-parse', 'HEAD'), git('rev-parse', 'HEAD^{tree}')))

    def test_cleanup_only_deletes_merged_task_tip_without_other_users(self):
        with repository() as refs:
            base, head, _ = refs
            git('branch', 'task/1', head)
            github = GitHub(pull(1, 'parent', retired=True), pull(2, 'task/1'))
            merged = github.prs[1]
            merged['head']['sha'] = head
            github.refs['task/1'] = head
            stacked.cleanup(REPO, merged, github)
            self.assertEqual(git('rev-parse', 'task/1'), head)
            github.prs.pop(2)
            github.refs['task/1'] = base
            stacked.cleanup(REPO, merged, github)
            self.assertEqual(git('rev-parse', 'task/1'), head)
            github.refs['task/1'] = head
            stacked.cleanup(REPO, merged, github)
            self.assertEqual(git('branch', '--list', 'task/1'), '')
            self.assertEqual(git('rev-parse', 'child'), head)
            self.assertEqual(git('rev-parse', 'main'), base)

    def test_conflicting_file_list_comes_from_bare_git_objects(self):
        with repository() as refs:
            _, head, _ = refs
            git('switch', '-q', 'stack/parent')
            Path('file').write_text('incompatible change')
            git('add', 'file')
            git('commit', '-qm', 'diverge')
            self.assertEqual(stacked.conflicts(git('rev-parse', 'HEAD'), head), ['file'])
