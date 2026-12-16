import {execFileSync} from 'node:child_process';

type Pull = {
  number: number;
  url: string;
  state: 'OPEN' | 'MERGED' | 'CLOSED';
  headRefOid: string;
  headRefName: string;
  baseRefName: string;
  isCrossRepository: boolean;
  isDraft: boolean;
  labels: {name: string}[];
  statusCheckRollup: {state?: string; status?: string; conclusion?: string}[] | null;
};

export function gh(cwd: string, ...args: string[]) {
  return execFileSync('gh', ['pr', ...args], {cwd, encoding: 'utf8', stdio: 'pipe'}).trim();
}

export type Status = Pick<Pull, 'number' | 'url' | 'state' | 'headRefOid' | 'headRefName'> & {
  base: string; draft: boolean; autoMerge: boolean; conflict: boolean; ci: 'none' | 'failed' | 'passed' | 'pending';
};

const fields = 'number,url,state,headRefName,headRefOid,baseRefName,isCrossRepository,isDraft,labels,statusCheckRollup';

function status(pr: Pull): Status {
  const checks = (pr.statusCheckRollup ?? []).map(check => check.state || check.conclusion || check.status);
  const ci = !checks.length ? 'none' : checks.some(state => ['FAILURE', 'CANCELLED', 'ERROR', 'TIMED_OUT', 'ACTION_REQUIRED', 'STARTUP_FAILURE', 'STALE'].includes(state ?? '')) ? 'failed'
    : checks.every(state => ['SUCCESS', 'SKIPPED', 'NEUTRAL'].includes(state ?? '')) ? 'passed' : 'pending';
  return {number: pr.number, url: pr.url, state: pr.state, headRefOid: pr.headRefOid, headRefName: pr.headRefName,
    base: pr.baseRefName, draft: pr.isDraft, autoMerge: pr.labels.some(label => label.name === 'automerge'),
    conflict: pr.labels.some(label => label.name === 'conflict'), ci};
}

export function pullRequest(path: string, branch: string): Status | null {
  const pulls: Pull[] = JSON.parse(gh(path, 'list', '--head', branch, '--state', 'all', '--json', fields));
  const local = pulls.filter(pr => !pr.isCrossRepository && pr.headRefName === branch);
  const pr = local.find(pr => pr.state === 'OPEN') ?? local[0];
  return pr ? status(pr) : null;
}

export function view(path: string, selector: string) {
  const pr: Pull = JSON.parse(gh(path, 'view', '--json', fields, '--', selector));
  if (pr.isCrossRepository) throw new Error('Expected a PR from this repository.');
  return status(pr);
}

export function pause(path: string, pr: Status) {
  if (pr.autoMerge) gh(path, 'edit', pr.url, '--remove-label', 'automerge');
  if (pr.state !== 'OPEN') throw new Error('An open PR is required; the PR was closed or merged.');
}

export function validate(path: string, pr: Status, branch: string, base: string, head: string) {
  if (pr.state !== 'OPEN' || pr.headRefName !== branch || `origin/${pr.base}` !== base || pr.headRefOid !== head) {
    pause(path, pr);
    throw new Error('The PR head or base changed. Run the task again to verify it.');
  }
}

export function resume(path: string, url: string, branch: string, base: string, head: string, auto: boolean) {
  let current = view(path, url);
  for (let attempt = 0; attempt < 5 && current.headRefOid !== head; attempt++) {
    validate(path, current, branch, base, current.headRefOid);
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 400);
    current = view(path, url);
  }
  validate(path, current, branch, base, head);
  if (current.base === 'main' || current.draft || !auto) {
    pause(path, current);
    return {pr: url, draft: current.draft, merge: current.base === 'main' ? 'manual' : 'draft'};
  }
  if (!current.autoMerge) {
    gh(path, 'edit', url, '--add-label', 'automerge');
    const labeled = view(path, url);
    validate(path, labeled, branch, base, head);
    if (labeled.draft) {
      pause(path, labeled);
      return {pr: url, draft: true, merge: 'draft'};
    }
  }
  return {pr: url, draft: false, merge: 'auto'};
}

export function publish(task: {path: string; base: string; branch: string; issue: number | null},
  existing: Status | null, commits: string[], draft: boolean, head: string) {
  const {path, base, branch, issue} = task;
  const title = commits[0].split('\n', 1)[0];
  const body = [...commits, ...issue ? [`Closes #${issue}`] : []].join('\n\n');
  const target = base.replace(/^(refs\/remotes\/origin\/|origin\/|refs\/heads\/)/, '');
  const details = ['--title', title, '--body', body];
  let pr: string;
  if (existing?.state === 'OPEN') {
    pr = existing.url;
    if (draft && !existing.draft) gh(path, 'ready', pr, '--undo');
    gh(path, 'edit', pr, ...details);
    if (!draft && existing.draft) gh(path, 'ready', pr);
  } else {
    pr = gh(path, 'create', '--head', branch, '--base', target, ...details, ...draft ? ['--draft'] : []);
  }
  return resume(path, pr, branch, base, head, !draft);
}
