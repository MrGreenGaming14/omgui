import {useCallback, useEffect, useRef, useState} from 'react';
import {Badge} from '@astryxdesign/core/Badge';
import {Button} from '@astryxdesign/core/Button';
import {Card} from '@astryxdesign/core/Card';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Heading, Text} from '@astryxdesign/core/Text';
import type {FullOutputRef} from '../shared/api';
import type {
  AgentItem,
  AgentPresence,
  AgentTranscriptPayload,
  BackgroundJobItem,
  SessionActivitySnapshot,
} from '../shared/sessionActivity';
import {MessageContent} from './ConversationContent';
import {FullOutputAction} from './FullOutputAction';
import {
  ACTIVITY_ACTIVE_POLL_MS,
  ACTIVITY_IDLE_POLL_MS,
  AGENT_TAIL_LINES,
  agentCountsByPresence,
  chooseInitialAgentPresence,
  filterAgentsByPresence,
  formatDurationMs,
  formatTimestampMs,
  runningJobCount,
  tailLines,
  toneClassName,
} from './sessionActivityModel';
import './sessionActivity.css';

function errorMessage(error: unknown): string {
  return error instanceof Error && error.message ? error.message : String(error);
}

interface ActivityState {
  sessionId: string | null;
  snapshot?: SessionActivitySnapshot;
  error?: string;
}

function useSessionActivity(sessionId: string | null, shown: boolean) {
  const [state, setState] = useState<ActivityState>({sessionId});
  const [revision, setRevision] = useState(0);
  const current = state.sessionId === sessionId ? state : {sessionId};

  const refresh = useCallback(() => {
    setRevision(n => n + 1);
  }, []);

  useEffect(() => {
    if (!sessionId || !shown) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout> | undefined;

    const poll = () => {
      void window.omgui.sessionActivity(sessionId).then(snapshot => {
        if (!active) return;
        setState({sessionId, snapshot});
        const busy = snapshot.waitBlocked
          || snapshot.agents.some(agent => agent.running || agent.pending || agent.waitingForInput)
          || snapshot.jobs.some(job => job.running);
        timer = setTimeout(poll, busy ? ACTIVITY_ACTIVE_POLL_MS : ACTIVITY_IDLE_POLL_MS);
      }, error => {
        if (!active) return;
        setState(prev => ({
          sessionId,
          snapshot: prev.sessionId === sessionId ? prev.snapshot : undefined,
          error: errorMessage(error),
        }));
        timer = setTimeout(poll, ACTIVITY_IDLE_POLL_MS);
      });
    };

    poll();
    return () => {
      active = false;
      if (timer) clearTimeout(timer);
    };
  }, [sessionId, shown, revision]);

  return {
    snapshot: current.snapshot,
    error: current.error,
    refresh,
  };
}

function OutputSection({
  output,
  preview,
  expanded,
  sessionId,
  fullOutput,
  showAll,
  onToggleExpand,
  onToggleShowAll,
}: {
  output: string;
  preview?: string;
  expanded: boolean;
  sessionId?: string;
  fullOutput?: FullOutputRef;
  showAll: boolean;
  onToggleExpand: () => void;
  onToggleShowAll: () => void;
}) {
  if (!output && !preview) return <FullOutputAction sessionId={sessionId} output={fullOutput} />;
  const tail = expanded
    ? (showAll ? {shown: output, totalLines: output.split(/\r?\n/).length, truncated: false} : tailLines(output, AGENT_TAIL_LINES))
    : undefined;

  return (
    <VStack gap={1} className="activity-output">
      {!expanded && preview && (
        <Text type="supporting" color="secondary" maxLines={2}>
          {preview}
        </Text>
      )}
      <HStack gap={2} wrap="wrap" vAlign="center">
        <Button
          size="sm"
          variant="ghost"
          label={expanded ? 'Collapse output' : 'Expand output'}
          onClick={onToggleExpand}
        />
        {expanded && (tail?.truncated || showAll) && (
          <Button
            size="sm"
            variant="ghost"
            label={showAll ? `Show last ${AGENT_TAIL_LINES} lines`
              : fullOutput ? `Show all ${tail?.totalLines ?? 0} preview lines` : `Show all (${tail?.totalLines ?? 0} lines)`}
            onClick={onToggleShowAll}
          />
        )}
      </HStack>
      {expanded && tail && (
        <pre className="activity-output-pre">{tail.shown || '(no output)'}</pre>
      )}
      {expanded && <FullOutputAction sessionId={sessionId} output={fullOutput} />}
    </VStack>
  );
}

function formatAgentSummary(agent: AgentItem): string {
  const summary = agent.summary;
  if (!summary) return '';
  const parts: string[] = [];
  if (summary.modelShort ?? summary.model) {
    parts.push(summary.modelShort ?? summary.model ?? '');
  }
  if (summary.totalTokens !== undefined) {
    parts.push(`${summary.totalTokens.toLocaleString()} tok`);
  }
  if (summary.contextPercent !== undefined) {
    parts.push(`${summary.contextPercent}% ctx`);
  }
  if (summary.costLabel) {
    parts.push(summary.costLabel);
  }
  if (summary.activity) {
    parts.push(summary.activity);
  }
  return parts.join(' · ');
}

function AgentCard({
  agent,
  busyAction,
  detailsOpen,
  outputExpanded,
  showAllOutput,
  onToggleDetails,
  onToggleOutput,
  onToggleShowAll,
  onOpenSession,
  onOpenTranscript,
  onDetach,
  onStop,
}: {
  agent: AgentItem;
  busyAction?: string;
  detailsOpen: boolean;
  outputExpanded: boolean;
  showAllOutput: boolean;
  onToggleDetails: () => void;
  onToggleOutput: () => void;
  onToggleShowAll: () => void;
  onOpenSession: (sessionId: string) => void;
  onOpenTranscript: (agent: AgentItem) => void;
  onDetach: (nodeId: number) => void;
  onStop: (nodeId: number) => void;
}) {
  const summaryText = formatAgentSummary(agent);
  const elapsed = formatDurationMs(agent.elapsedMs);
  const busy = Boolean(busyAction);

  return (
    <Card className="activity-card" data-wait-blocked={agent.waitingOn ? 'true' : undefined}>
      <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
        <StackItem size="fill">
          <Text weight="semibold" maxLines={2} className="activity-title">
            {agent.title}
          </Text>
        </StackItem>
        <HStack gap={2} wrap="wrap" vAlign="center">
          <Text type="supporting" className={toneClassName(agent.tone)}>
            {agent.statusLabel}
          </Text>
          {agent.waitingOn && (
            <Text type="supporting" className="activity-tone-warn">
              Wait-blocked
            </Text>
          )}
          {agent.delegatedAccess && (
            <Text type="supporting" color="secondary">
              {agent.delegatedAccess}
            </Text>
          )}
          {agent.detached && (
            <Text type="supporting" color="secondary">
              Detached
            </Text>
          )}
          {agent.exitCode !== undefined && (
            <Text type="supporting" color="secondary">
              exit {agent.exitCode}
            </Text>
          )}
          {elapsed && (
            <Text type="supporting" color="secondary" hasTabularNumbers>
              {elapsed}
            </Text>
          )}
        </HStack>
      </HStack>

      {summaryText && (
        <Text type="supporting" color="secondary" className="activity-summary-line">
          {summaryText}
        </Text>
      )}

      <HStack gap={2} wrap="wrap" vAlign="center">
        {agent.canOpenSession && agent.childSessionId && (
          <Button
            size="sm"
            variant="secondary"
            label="Open"
            isDisabled={busy}
            onClick={() => onOpenSession(agent.childSessionId!)}
          />
        )}
        {agent.hasTranscript && (
          <Button
            size="sm"
            variant="secondary"
            label="Transcript"
            isDisabled={busy}
            onClick={() => onOpenTranscript(agent)}
          />
        )}
        {agent.details && agent.details.sections.length > 0 && (
          <Button
            size="sm"
            variant="ghost"
            label={detailsOpen ? 'Hide details' : 'Details'}
            aria-expanded={detailsOpen}
            onClick={onToggleDetails}
          />
        )}
        {agent.canDetach && (
          <Button
            size="sm"
            variant="secondary"
            label={busyAction === 'detach' ? 'Detaching…' : 'Detach'}
            isDisabled={busy}
            onClick={() => onDetach(agent.nodeId)}
          />
        )}
        {agent.canStop && (
          <Button
            size="sm"
            variant="destructive"
            label={busyAction === 'stop' ? 'Stopping…' : 'Stop'}
            isDisabled={busy}
            onClick={() => onStop(agent.nodeId)}
          />
        )}
      </HStack>

      {detailsOpen && agent.details && (
        <VStack gap={2} className="activity-details">
          {agent.details.sections.map(section => (
            <VStack key={section.title} gap={1} className="activity-detail-section">
              <Text type="label" weight="semibold">
                {section.title}
              </Text>
              {section.fields.map(field => {
                const timestamp = field.timestampMs ? formatTimestampMs(field.timestampMs) : '';
                const displayValue = timestamp && timestamp !== field.value
                  ? `${field.value} (${timestamp})`
                  : field.value;
                return (
                  <section key={`${section.title}:${field.label}`} className="activity-detail-row">
                    <Text type="supporting" color="secondary">
                      {field.label}
                    </Text>
                    <Text type="supporting" className="activity-detail-value">
                      {displayValue}
                    </Text>
                  </section>
                );
              })}
            </VStack>
          ))}
        </VStack>
      )}

      <OutputSection
        output={agent.output}
        preview={agent.outputPreview}
        expanded={outputExpanded}
        showAll={showAllOutput}
        onToggleExpand={onToggleOutput}
        onToggleShowAll={onToggleShowAll}
      />
    </Card>
  );
}

export function LiveAgentsPanel({
  sessionId,
  shown,
  onSelectSession,
}: {
  sessionId: string | null;
  shown: boolean;
  onSelectSession: (sessionId: string) => void;
}) {
  const {snapshot, error, refresh} = useSessionActivity(sessionId, shown);
  const [presence, setPresence] = useState<AgentPresence>('live');
  const pickedPresenceRef = useRef<{sessionId: string | null; picked: boolean}>({sessionId, picked: false});
  const [detailsOpenIds, setDetailsOpenIds] = useState<ReadonlySet<number>>(() => new Set());
  const [outputOpenIds, setOutputOpenIds] = useState<ReadonlySet<number>>(() => new Set());
  const [showAllIds, setShowAllIds] = useState<ReadonlySet<number>>(() => new Set());
  const [busyByNode, setBusyByNode] = useState<Readonly<Record<number, string>>>({});
  const [actionError, setActionError] = useState<string>();
  const [transcriptModal, setTranscriptModal] = useState<{
    title: string;
    loading: boolean;
    payload?: AgentTranscriptPayload;
    error?: string;
  }>();

  useEffect(() => {
    pickedPresenceRef.current = {sessionId, picked: false};
    setDetailsOpenIds(new Set());
    setOutputOpenIds(new Set());
    setShowAllIds(new Set());
    setBusyByNode({});
    setActionError(undefined);
    setTranscriptModal(undefined);
  }, [sessionId]);

  useEffect(() => {
    if (!snapshot || snapshot.sessionId !== sessionId) return;
    if (pickedPresenceRef.current.sessionId === sessionId && !pickedPresenceRef.current.picked) {
      pickedPresenceRef.current.picked = true;
      setPresence(chooseInitialAgentPresence(snapshot.agents));
    }
  }, [snapshot, sessionId]);

  const toggleId = (
    setter: React.Dispatch<React.SetStateAction<ReadonlySet<number>>>,
    nodeId: number,
  ) => {
    setter(prev => {
      const next = new Set(prev);
      if (next.has(nodeId)) next.delete(nodeId);
      else next.add(nodeId);
      return next;
    });
  };

  const runNodeAction = async (nodeId: number, kind: 'detach' | 'stop', fn: () => Promise<void>) => {
    setActionError(undefined);
    setBusyByNode(prev => ({...prev, [nodeId]: kind}));
    try {
      await fn();
      refresh();
    } catch (cause) {
      setActionError(errorMessage(cause));
    } finally {
      setBusyByNode(prev => {
        const next = {...prev};
        delete next[nodeId];
        return next;
      });
    }
  };

  const openTranscript = async (agent: AgentItem) => {
    if (!sessionId) return;
    setTranscriptModal({title: agent.fullTitle ?? agent.title, loading: true});
    try {
      const payload = await window.omgui.sessionAgentTranscript(sessionId, agent.nodeId);
      setTranscriptModal({title: payload.title, loading: false, payload});
    } catch (cause) {
      setTranscriptModal({
        title: agent.fullTitle ?? agent.title,
        loading: false,
        error: errorMessage(cause),
      });
    }
  };

  if (!sessionId) {
    return (
      <section className="activity-tile" aria-label="Live Agents">
        <Heading level={2}>Live Agents</Heading>
        <Text color="secondary">Select a session to inspect delegated and live agents.</Text>
      </section>
    );
  }

  const agents = snapshot?.agents ?? [];
  const counts = agentCountsByPresence(agents);
  const visibleAgents = filterAgentsByPresence(agents, presence);

  return (
    <section className="activity-tile" aria-label="Live Agents">
      <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
        <Heading level={2}>Live Agents</Heading>
        <HStack gap={2} vAlign="center">
          {counts.live > 0 && <Badge label={counts.live} variant="neutral" />}
          <Button size="sm" variant="ghost" label="Refresh" onClick={refresh} />
        </HStack>
      </HStack>

      <SegmentedControl
        label="Agent presence"
        size="sm"
        value={presence}
        onChange={value => setPresence(value as AgentPresence)}
      >
        <SegmentedControlItem value="live" label={`Live (${counts.live})`} />
        <SegmentedControlItem value="idle" label={`Idle (${counts.idle})`} />
        <SegmentedControlItem value="asleep" label={`Asleep (${counts.asleep})`} />
      </SegmentedControl>

      {snapshot?.waitBlocked && (
        <section className="activity-wait-banner" role="status">
          <Text type="supporting" className="activity-tone-warn">
            Current turn is waiting on active subagent output.
          </Text>
        </section>
      )}

      {(error || actionError) && (
        <Text type="supporting" role="alert" className="activity-error">
          {actionError ?? error}
        </Text>
      )}

      {!snapshot && !error ? (
        <Spinner label="Loading live agents…" />
      ) : visibleAgents.length === 0 ? (
        <Text color="secondary">No {presence} agents in this session.</Text>
      ) : (
        <VStack gap={2} className="activity-list">
          {visibleAgents.map(agent => (
            <AgentCard
              key={agent.nodeId}
              agent={agent}
              busyAction={busyByNode[agent.nodeId]}
              detailsOpen={detailsOpenIds.has(agent.nodeId)}
              outputExpanded={outputOpenIds.has(agent.nodeId)}
              showAllOutput={showAllIds.has(agent.nodeId)}
              onToggleDetails={() => toggleId(setDetailsOpenIds, agent.nodeId)}
              onToggleOutput={() => toggleId(setOutputOpenIds, agent.nodeId)}
              onToggleShowAll={() => toggleId(setShowAllIds, agent.nodeId)}
              onOpenSession={onSelectSession}
              onOpenTranscript={openTranscript}
              onDetach={nodeId => void runNodeAction(nodeId, 'detach', async () => {
                const detachedId = await window.omgui.sessionAgentDetach(sessionId, nodeId);
                if (detachedId) onSelectSession(detachedId);
              })}
              onStop={nodeId => void runNodeAction(nodeId, 'stop', () => window.omgui.sessionJobStop(sessionId, nodeId))}
            />
          ))}
        </VStack>
      )}

      {transcriptModal && (
        <Dialog
          isOpen
          aria-label={`Agent transcript: ${transcriptModal.title}`}
          width="min(90vw, 48rem)"
          maxHeight="85dvh"
          onOpenChange={open => { if (!open) setTranscriptModal(undefined); }}
        >
          <DialogHeader
            title={transcriptModal.title}
            onOpenChange={open => { if (!open) setTranscriptModal(undefined); }}
          />
          <section className="agent-transcript-dialog">
            {transcriptModal.loading ? (
              <Spinner label="Loading transcript…" />
            ) : transcriptModal.error ? (
              <Text role="alert" className="activity-error">{transcriptModal.error}</Text>
            ) : transcriptModal.payload && transcriptModal.payload.transcript.messages.length === 0 ? (
              <Text color="secondary">No transcript messages yet.</Text>
            ) : (
              transcriptModal.payload?.transcript.messages.map(message => (
                <VStack key={message.id} gap={1}>
                  <Text type="label" color="secondary">
                    {message.role}
                  </Text>
                  <MessageContent
                    role={message.role}
                    text={message.text}
                    sessionId={message.role === 'assistant' ? sessionId : undefined}
                    activity={message.activity}
                    working={transcriptModal.payload?.transcript.working}
                  />
                </VStack>
              ))
            )}
          </section>
        </Dialog>
      )}
    </section>
  );
}

function JobCard({
  sessionId,
  job,
  stopping,
  expanded,
  showAllOutput,
  onToggleExpand,
  onToggleShowAll,
  onStop,
}: {
  sessionId: string;
  job: BackgroundJobItem;
  stopping: boolean;
  expanded: boolean;
  showAllOutput: boolean;
  onToggleExpand: () => void;
  onToggleShowAll: () => void;
  onStop: (nodeId: number) => void;
}) {
  const elapsed = formatDurationMs(job.elapsedMs);

  return (
    <Card className="activity-card" data-wait-blocked={job.waitingOn ? 'true' : undefined}>
      <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
        <StackItem size="fill">
          <Text weight="semibold" maxLines={2} className="activity-title">
            {job.title}
          </Text>
        </StackItem>
        <HStack gap={2} wrap="wrap" vAlign="center">
          <Text type="supporting" className={toneClassName(job.tone)}>
            {job.statusLabel}
          </Text>
          {job.waitingOn && (
            <Text type="supporting" className="activity-tone-warn">
              Wait-blocked
            </Text>
          )}
          {job.detached && (
            <Text type="supporting" color="secondary">
              Detached
            </Text>
          )}
          {job.exitCode !== undefined && (
            <Text type="supporting" color="secondary">
              exit {job.exitCode}
            </Text>
          )}
          {elapsed && (
            <Text type="supporting" color="secondary" hasTabularNumbers>
              {elapsed}
            </Text>
          )}
          {job.canStop && (
            <Button
              size="sm"
              variant="destructive"
              label={stopping ? 'Cancelling…' : 'Cancel'}
              isDisabled={stopping}
              onClick={() => onStop(job.nodeId)}
            />
          )}
        </HStack>
      </HStack>

      <OutputSection
        output={job.output}
        preview={job.outputPreview}
        expanded={expanded}
        sessionId={sessionId}
        fullOutput={job.fullOutput}
        showAll={showAllOutput}
        onToggleExpand={onToggleExpand}
        onToggleShowAll={onToggleShowAll}
      />
    </Card>
  );
}

export function BackgroundJobsPanel({
  sessionId,
  shown,
}: {
  sessionId: string | null;
  shown: boolean;
}) {
  const {snapshot, error, refresh} = useSessionActivity(sessionId, shown);
  const [expandedIds, setExpandedIds] = useState<ReadonlySet<number>>(() => new Set());
  const [showAllIds, setShowAllIds] = useState<ReadonlySet<number>>(() => new Set());
  const [stoppingIds, setStoppingIds] = useState<ReadonlySet<number>>(() => new Set());
  const [actionError, setActionError] = useState<string>();

  useEffect(() => {
    setExpandedIds(new Set());
    setShowAllIds(new Set());
    setStoppingIds(new Set());
    setActionError(undefined);
  }, [sessionId]);

  const toggleId = (
    setter: React.Dispatch<React.SetStateAction<ReadonlySet<number>>>,
    nodeId: number,
  ) => {
    setter(prev => {
      const next = new Set(prev);
      if (next.has(nodeId)) next.delete(nodeId);
      else next.add(nodeId);
      return next;
    });
  };

  const stopJob = async (nodeId: number) => {
    if (!sessionId) return;
    setActionError(undefined);
    setStoppingIds(prev => new Set(prev).add(nodeId));
    try {
      await window.omgui.sessionJobStop(sessionId, nodeId);
      refresh();
    } catch (cause) {
      setActionError(errorMessage(cause));
    } finally {
      setStoppingIds(prev => {
        const next = new Set(prev);
        next.delete(nodeId);
        return next;
      });
    }
  };

  if (!sessionId) {
    return (
      <section className="activity-tile" aria-label="Background Jobs">
        <Heading level={2}>Background Jobs</Heading>
        <Text color="secondary">Select a session to monitor background shell jobs.</Text>
      </section>
    );
  }

  const jobs = snapshot?.jobs ?? [];
  const running = runningJobCount(jobs);

  return (
    <section className="activity-tile" aria-label="Background Jobs">
      <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
        <HStack gap={2} vAlign="center">
          <Heading level={2}>Background Jobs</Heading>
          {running > 0 && (
            <HStack gap={1} vAlign="center">
              <Badge label={running} variant="neutral" />
              <Text type="supporting" color="secondary">running</Text>
            </HStack>
          )}
        </HStack>
        <Button size="sm" variant="ghost" label="Refresh" onClick={refresh} />
      </HStack>

      {snapshot?.waitBlocked && (
        <section className="activity-wait-banner" role="status">
          <Text type="supporting" className="activity-tone-warn">
            Current turn is wait-blocked by background work.
          </Text>
        </section>
      )}

      {(error || actionError) && (
        <Text type="supporting" role="alert" className="activity-error">
          {actionError ?? error}
        </Text>
      )}

      {!snapshot && !error ? (
        <Spinner label="Loading background jobs…" />
      ) : jobs.length === 0 ? (
        <Text color="secondary">No background jobs in this session.</Text>
      ) : (
        <VStack gap={2} className="activity-list">
          {jobs.map(job => (
            <JobCard
              key={job.nodeId}
              sessionId={sessionId}
              job={job}
              stopping={stoppingIds.has(job.nodeId)}
              expanded={expandedIds.has(job.nodeId)}
              showAllOutput={showAllIds.has(job.nodeId)}
              onToggleExpand={() => toggleId(setExpandedIds, job.nodeId)}
              onToggleShowAll={() => toggleId(setShowAllIds, job.nodeId)}
              onStop={nodeId => void stopJob(nodeId)}
            />
          ))}
        </VStack>
      )}
    </section>
  );
}
