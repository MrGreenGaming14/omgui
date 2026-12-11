import {Activity, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog} from '@astryxdesign/core/Dialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {ProgressBar} from '@astryxdesign/core/ProgressBar';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Selector} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import type {JamAction, JamRun} from '../shared/jam';
import {JamBoard} from './JamBoard';
import {JamGraph} from './JamGraph';
import {useJamSession} from './jamSession';
import './jamPanel.css';

type Tile = 'jam' | 'jam.board' | 'jam.graph';
type RunCommand = 'pause' | 'resume' | 'cancel' | 'rerun';
const commands = {pause: 'Pause', resume: 'Resume', cancel: 'Cancel run', rerun: 'Run again'};
const live = (run: JamRun) => run.state === 'running' || run.state === 'paused';

function RunControls({run, hasLiveRun, act}: {run: JamRun; hasLiveRun: boolean; act: (action: JamAction) => Promise<void>}) {
  const [confirm, setConfirm] = useState<RunCommand>();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState('');
  async function apply(kind: RunCommand) {
    setConfirm(undefined); setPending(true); setError('');
    try { await act({kind, run: run.id}); }
    catch (reason) { setError(reason instanceof Error ? reason.message : String(reason)); }
    finally { setPending(false); }
  }
  function button(kind: RunCommand, ask = false) {
    return <Button size="sm" variant="secondary" label={commands[kind]} isDisabled={pending}
      onClick={() => ask ? setConfirm(kind) : void apply(kind)} />;
  }
  return <>
    {error && <Text role="alert">{error}</Text>}
    {live(run) ? <>{button(run.state === 'running' ? 'pause' : 'resume')}{button('cancel', true)}</>
      : !hasLiveRun && button('rerun', true)}
    {confirm && <Dialog aria-label={commands[confirm]} isOpen onOpenChange={open => { if (!open) setConfirm(undefined); }}>
      <VStack gap={3}>
        <Text weight="semibold">{confirm === 'cancel' ? `Cancel ${run.title}?` : `Run ${run.title} again?`}</Text>
        <Text>{confirm === 'cancel' ? 'This stops the active run.' : 'This starts a new run of this graph with the Jam’s current permissions.'}</Text>
        <HStack justify="end" gap={2}>
          <Button label="Back" variant="ghost" onClick={() => setConfirm(undefined)} />
          <Button label={commands[confirm]} onClick={() => void apply(confirm)} />
        </HStack>
      </VStack>
    </Dialog>}
  </>;
}

function SessionJam({tile, sessionId}: {tile: Tile; sessionId: string}) {
  const {state: {snapshot, error}, act, refresh} = useJamSession(sessionId);
  const [page, setPage] = useState(tile === 'jam.graph' ? 'graph' : 'board');
  const [visitedBoth, setVisitedBoth] = useState(false);
  const [history, setHistory] = useState<string | undefined>();
  const runs = snapshot?.runs;
  const active = runs?.find(live);
  const primary = active ?? runs?.[0];
  const graphRun = (history ? runs?.find(item => item.id === history) : undefined) ?? primary;
  const run = page === 'graph' ? graphRun : primary;
  const unread = snapshot?.posts.reduce((n, post) => n + Number(post.unread), 0) ?? 0;
  const completed = run?.nodes.reduce((n, node) => n + Number(node.state === 'done' || node.state === 'failed'), 0) ?? 0;

  return <>
    <HStack as="header" className="jam-toolbar" align="center" wrap="wrap" gap={2}>
      <SegmentedControl label="Jam view" value={page} onChange={next => { setVisitedBoth(true); setPage(next); }} size="sm">
        <SegmentedControlItem value="board" label={unread ? `Board ${unread}` : 'Board'} />
        <SegmentedControlItem value="graph" label="Graph" />
      </SegmentedControl>
      {run && <>
        <Text className="jam-run-state" data-state={run.state}>{run.state}</Text>
        {run.nodes.length > 0 && <HStack className="jam-progress" gap={2} align="center">
          <ProgressBar label="Completed nodes" isLabelHidden max={run.nodes.length} value={completed}
            variant={run.state === 'failed' ? 'error' : run.state === 'finished' ? 'success' : 'accent'} />
          <Text type="supporting">{completed}/{run.nodes.length}</Text>
        </HStack>}
        <HStack className="jam-actions" align="center" wrap="wrap" gap={2}>
          {page === 'graph' && runs && runs.length > 1 && <Selector label="Run history" isLabelHidden value={run.id} size="sm" variant="ghost"
            options={runs.map(item => ({value: item.id, label: `${item.title} · ${item.id}`}))}
            onChange={id => setHistory(id === primary?.id ? undefined : id ?? undefined)} />}
          <RunControls key={run.id} run={run} act={act} hasLiveRun={!!active} />
        </HStack>
      </>}
    </HStack>
    {error && <HStack className="jam-notice" gap={2} align="center"><Text role="alert">{error}</Text><Button label="Retry" size="sm" onClick={() => void refresh()} /></HStack>}
    {!snapshot ? !error && <Text className="jam-notice" role="status">Loading Jam…</Text>
      : !snapshot.root ? <Text className="jam-notice">No Jam in this conversation. Send a message containing “jammin” to start one.</Text>
      : <>
        {(page === 'board' || visitedBoth) && <Activity mode={page === 'board' ? 'visible' : 'hidden'}>
          <JamBoard snapshot={snapshot} act={act} />
        </Activity>}
        {(page === 'graph' || visitedBoth) && <Activity mode={page === 'graph' ? 'visible' : 'hidden'}>
          {graphRun ? <>
            <Text className="jam-run-banner" data-state={graphRun.state}>{graphRun.title} · {graphRun.state}{graphRun.outcome ? ` with outcome ${graphRun.outcome}` : ''}</Text>
            <JamGraph key={graphRun.id} run={graphRun} act={act} />
          </> : <Text className="jam-notice">No graph runs yet. Ask the lead to create a Jam graph in this conversation.</Text>}
        </Activity>}
      </>}
  </>;
}

export function JamPanel({tile, sessionId}: {tile: Tile; sessionId: string | null}) {
  return <VStack as="section" className="jam-workspace" aria-label={tile === 'jam.graph' ? 'Jam Graph' : tile === 'jam.board' ? 'Jam Board' : 'Jam'} gap={0}>
    {sessionId ? <SessionJam key={sessionId} tile={tile} sessionId={sessionId} />
      : <Text className="jam-notice">Select a conversation to open its Jam workspace.</Text>}
  </VStack>;
}
