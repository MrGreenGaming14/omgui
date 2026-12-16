import {execFileSync} from 'node:child_process';

type Pull = {
  number: number;
  url: string;
  state: 'OPEN' | 'MERGED' | 'CLOSED';
  headRefOid: string;
  baseRefName: string;
  isCrossRepository: boolean;
  isDraft: boolean;
  labels: {name: string}[];
  statusCheckRollup: {state?: string; status?: string; conclusion?: string}[] | null;
};

export function gh(cwd: string, ...args: string[]) {
  return execFileSync('gh', ['pr', ...args], {cwd, encoding: 'utf8', stdio: 'pipe'}).trim();
}

type Status = Pick<Pull, 'number' | 'url' | 'state' | 'headRefOid'> & {
  base: string; draft: boolean; autoMerge: boolean; ci: 'none' | 'failed' | 'passed' | 'pending';
};

export function pullRequest(path: string, branch: string): Status | null {
  const fields = 'number,url,state,headRefOid,baseRefName,isCrossRepository,isDraft,labels,statusCheckRollup';
  const pulls: Pull[] = JSON.parse(gh(path, 'list', '--head', branch, '--state', 'all', '--json', fields));
  const local = pulls.filter(pr => !pr.isCrossRepository);
  const pr = local.find(pr => pr.state === 'OPEN') ?? local[0];
  if (!pr) return null;
  const checks = (pr.statusCheckRollup ?? []).map(check => check.state || check.conclusion || check.status);
  const ci = !checks.length ? 'none' : checks.some(state => ['FAILURE', 'CANCELLED', 'ERROR', 'TIMED_OUT', 'ACTION_REQUIRED', 'STARTUP_FAILURE', 'STALE'].includes(state ?? '')) ? 'failed'
    : checks.every(state => ['SUCCESS', 'SKIPPED', 'NEUTRAL'].includes(state ?? '')) ? 'passed' : 'pending';
  return {number: pr.number, url: pr.url, state: pr.state, headRefOid: pr.headRefOid,
    base: pr.baseRefName, draft: pr.isDraft, autoMerge: pr.labels.some(label => label.name === 'automerge'), ci};
}

export function publish(task: {path: string; base: string; branch: string; issue: number | null},
  existing: Status | null, commits: string[], draft: boolean) {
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
  const current: Pick<Pull, 'baseRefName' | 'isDraft' | 'labels'> = JSON.parse(gh(path, 'view', pr, '--json', 'baseRefName,isDraft,labels'));
  const labeled = current.labels.some(label => label.name === 'automerge');
  if (current.baseRefName === 'main' || current.isDraft || draft) {
    if (labeled) gh(path, 'edit', pr, '--remove-label', 'automerge');
    return {pr, draft: current.isDraft, merge: current.baseRefName === 'main' ? 'manual' : 'draft'};
  }
  if (current.baseRefName !== target) throw new Error('The PR base changed. Run task ship again to verify it.');
  if (!labeled) gh(path, 'edit', pr, '--add-label', 'automerge');
  return {pr, draft, merge: 'auto'};
}
