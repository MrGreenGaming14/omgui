import {useState, type ReactNode} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {JamProgram, JamReviews} from '../shared/jam';
import {useJamReviews, type JamReviewFeed as Feed} from './jamSession';

function ProgramCard({program, snapshot, feed, onReview, dismiss}: {
  program: JamProgram; snapshot: JamReviews; feed: Feed; onReview(): void; dismiss(): void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const {path, token, state, outcome, exit, output} = program;
  const {title, run, paused} = snapshot;
  async function answer(allow: boolean) {
    if (!run || !token || busy) return;
    setBusy(true);
    setError('');
    onReview();
    try {
      await feed.act({kind: 'review', run, path, token, allow});
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
      await feed.refresh();
    } finally { setBusy(false); }
  }
  const held = state === 'held';
  return <VStack as="section" gap={2} padding={3} aria-label={`Jam program ${path}`}
    style={{overflowWrap: 'anywhere', background: 'var(--color-background-card)'}}>
    <Text weight="semibold">{title} · {path}</Text>
    <Text type="supporting" color="secondary">Run {run} · Visit {program.visit}</Text>
    {held ? <>
      <Text type="label">Command and arguments</Text>
      <Text type="code" style={{whiteSpace: 'pre-wrap'}}>{program.command}</Text>
      <Text type="label">Working directory</Text>
      <Text type="code" style={{whiteSpace: 'pre-wrap'}}>{program.cwd}</Text>
      <Text type="supporting">Approval also applies to matching commands in this Jam. {paused && 'This run is paused. Resume it to execute.'}</Text>
      {!token && <Text role="alert">This saved request cannot be reviewed. Cancel and start a new run.</Text>}
      {error && <Text role="alert">{error}</Text>}
      <HStack gap={2} wrap="wrap">
        <Button label={paused ? 'Approve' : 'Approve and run'} size="sm" isDisabled={busy || !token || !!feed.state.error} onClick={() => void answer(true)} />
        <Button label="Deny" size="sm" variant="secondary" isDisabled={busy || !token || !!feed.state.error} onClick={() => void answer(false)} />
      </HStack>
    </> : <>
      <HStack gap={2} vAlign="center" wrap="wrap">
        <Text role="status">{outcome ?? state}{exit !== null && ` · Exit ${exit}`}</Text>
        <Button label="Dismiss" size="sm" variant="ghost" onClick={dismiss} />
      </HStack>
      {output && <Text type="code" style={{whiteSpace: 'pre-wrap'}}>{output}</Text>}
    </>}
  </VStack>;
}

function RunReviews({feed, snapshot, empty}: {feed: Feed; snapshot: JamReviews; empty?: ReactNode}) {
  // Only keep results for decisions made here. A past completion is never
  // shown as a pending request when switching sessions or starting a new run.
  const [reviewed, setReviewed] = useState<ReadonlySet<string>>(() => new Set());
  const cards = snapshot.programs.flatMap(program => {
    const key = `${program.visit}:${program.path}`;
    if (program.state !== 'held' && !reviewed.has(key)) return [];
    return [<ProgramCard key={`${key}:${program.token}`} program={program} snapshot={snapshot} feed={feed}
      onReview={() => setReviewed(prev => new Set(prev).add(key))}
      dismiss={() => setReviewed(prev => { const next = new Set(prev); next.delete(key); return next; })} />];
  });
  if (!cards.length) return empty ?? null;
  return <VStack gap={2} className="jam-incidents">{cards}</VStack>;
}

export function JamProgramReviews({sessionId, empty}: {sessionId: string; empty?: ReactNode}) {
  const feed = useJamReviews(sessionId);
  const {snapshot, error} = feed.state;
  if (error) return <Text role="alert">Cannot read Jam approvals: {error}</Text>;
  if (!snapshot) return empty ? <Text role="status">Checking Jam approvals…</Text> : null;
  return <RunReviews key={`${sessionId}:${snapshot.run}`} feed={feed} snapshot={snapshot} empty={empty} />;
}
