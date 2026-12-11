import {useCallback, useEffect, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Card} from '@astryxdesign/core/Card';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Markdown} from '@astryxdesign/core/Markdown';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Heading, Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import type {BtwRecord, BtwSnapshot} from '../shared/sessionActivity';
import {
  BTW_ACTIVE_POLL_MS,
  BTW_IDLE_POLL_MS,
  btwUnavailableMessage,
  canAskBtw,
  isBtwBusy,
  isBtwRecordRunning,
  upsertBtwRecord,
} from './sessionActivityModel';
import './sessionActivity.css';

function errorMessage(error: unknown): string {
  return error instanceof Error && error.message ? error.message : String(error);
}

interface BtwState {
  sessionId: string | null;
  snapshot?: BtwSnapshot;
  error?: string;
}

export function SideQuestionsPanel({
  sessionId,
  shown,
}: {
  sessionId: string | null;
  shown: boolean;
}) {
  const [state, setState] = useState<BtwState>({sessionId});
  const [revision, setRevision] = useState(0);
  const [question, setQuestion] = useState('');
  const [followUps, setFollowUps] = useState<Readonly<Record<string, string>>>({});
  const [askingTarget, setAskingTarget] = useState<string>();
  const [cancellingId, setCancellingId] = useState<string>();
  const [actionError, setActionError] = useState<string>();

  const current = state.sessionId === sessionId ? state : {sessionId};

  const refresh = useCallback(() => {
    setRevision(n => n + 1);
  }, []);

  useEffect(() => {
    setQuestion('');
    setFollowUps({});
    setAskingTarget(undefined);
    setCancellingId(undefined);
    setActionError(undefined);
  }, [sessionId]);

  useEffect(() => {
    if (!sessionId || !shown) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout> | undefined;

    const poll = () => {
      void window.omgui.sessionBtw(sessionId).then(snapshot => {
        if (!active) return;
        setState({sessionId, snapshot});
        timer = setTimeout(poll, isBtwBusy(snapshot) ? BTW_ACTIVE_POLL_MS : BTW_IDLE_POLL_MS);
      }, error => {
        if (!active) return;
        setState(prev => ({
          sessionId,
          snapshot: prev.sessionId === sessionId ? prev.snapshot : undefined,
          error: errorMessage(error),
        }));
        timer = setTimeout(poll, BTW_IDLE_POLL_MS);
      });
    };

    poll();
    return () => {
      active = false;
      if (timer) clearTimeout(timer);
    };
  }, [sessionId, shown, revision]);

  const askQuestion = async (prompt: string, recordId: string | null) => {
    if (!sessionId || !canAskBtw(current.snapshot, prompt)) return;
    const targetKey = recordId ?? '__root__';
    setActionError(undefined);
    setAskingTarget(targetKey);
    try {
      const record = await window.omgui.sessionBtwAsk(sessionId, prompt.trim(), recordId);
      if (recordId === null) {
        setQuestion('');
      } else {
        setFollowUps(prev => {
          const next = {...prev};
          delete next[recordId];
          return next;
        });
      }
      setState(prev => {
        if (prev.sessionId !== sessionId || !prev.snapshot) return prev;
        return {
          ...prev,
          snapshot: {
            ...prev.snapshot,
            running: true,
            records: upsertBtwRecord(prev.snapshot.records, record),
          },
        };
      });
      refresh();
    } catch (cause) {
      setActionError(errorMessage(cause));
    } finally {
      setAskingTarget(undefined);
    }
  };

  const cancelRecord = async (record: BtwRecord) => {
    if (!sessionId) return;
    setActionError(undefined);
    setCancellingId(record.id);
    try {
      await window.omgui.sessionBtwCancel(sessionId, record.id);
      refresh();
    } catch (cause) {
      setActionError(errorMessage(cause));
    } finally {
      setCancellingId(undefined);
    }
  };

  if (!sessionId) {
    return (
      <section className="activity-tile" aria-label="Side questions">
        <Heading level={2}>Side questions</Heading>
        <Text color="secondary">Select a session to ask side questions.</Text>
      </section>
    );
  }

  const snapshot = current.snapshot;
  const ready = Boolean(snapshot?.available && snapshot?.bound);
  const unavailableNote = btwUnavailableMessage(snapshot);
  const records = snapshot?.records ?? [];

  return (
    <section className="activity-tile" aria-label="Side questions">
      <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
        <Heading level={2}>Side questions</Heading>
        <Button size="sm" variant="ghost" label="Refresh" onClick={refresh} />
      </HStack>

      {(current.error || actionError) && (
        <Text type="supporting" role="alert" className="activity-error">
          {actionError ?? current.error}
        </Text>
      )}

      {!snapshot && !current.error ? (
        <Spinner label="Loading side questions…" />
      ) : !ready ? (
        <Text color="secondary" role="status">
          {unavailableNote}
        </Text>
      ) : (
        <HStack gap={2} vAlign="center">
          <StackItem size="fill">
            <TextInput
              label="Ask a side question"
              isLabelHidden
              placeholder="Ask a side question without interrupting the main turn…"
              width="100%"
              value={question}
              isDisabled={askingTarget === '__root__'}
              onChange={setQuestion}
              onEnter={() => void askQuestion(question, null)}
            />
          </StackItem>
          <Button
            size="sm"
            variant="primary"
            label={askingTarget === '__root__' ? 'Asking…' : 'Ask'}
            isDisabled={!canAskBtw(snapshot, question) || askingTarget === '__root__'}
            onClick={() => void askQuestion(question, null)}
          />
        </HStack>
      )}

      {ready && records.length === 0 && (
        <Text color="secondary">No side questions asked in this session yet.</Text>
      )}

      {records.length > 0 && (
        <VStack gap={2} className="activity-list">
          {records.map(record => {
            const recordRunning = isBtwRecordRunning(record);
            const followUpDraft = followUps[record.id] ?? '';
            const sendingFollowUp = askingTarget === record.id;

            return (
              <Card key={record.id} className="btw-card">
                <HStack gap={2} vAlign="center" hAlign="between">
                  <StackItem size="fill">
                    <Text className="btw-question">{record.question}</Text>
                  </StackItem>
                  {recordRunning && (
                    <Button
                      size="sm"
                      variant="secondary"
                      label={cancellingId === record.id ? 'Cancelling…' : 'Cancel'}
                      isDisabled={cancellingId === record.id}
                      onClick={() => void cancelRecord(record)}
                    />
                  )}
                </HStack>

                {record.answer ? (
                  <section className="btw-answer">
                    <Markdown headingLevelStart={4}>{record.answer}</Markdown>
                  </section>
                ) : record.status === 'running' ? (
                  <Spinner label="Thinking…" />
                ) : null}

                {record.status === 'cancelled' && !record.error && (
                  <Text type="supporting" color="secondary">
                    Cancelled
                  </Text>
                )}

                {record.error && (
                  <Text type="supporting" role="alert" className="activity-error">
                    {record.error}
                  </Text>
                )}

                {record.followUps.length > 0 && (
                  <VStack gap={2} className="btw-followups">
                    {record.followUps.map((turn, index) => (
                      <VStack key={`${record.id}:turn:${index}`} gap={1}>
                        <Text className="btw-question">{turn.question}</Text>
                        {turn.answer ? (
                          <section className="btw-answer">
                            <Markdown headingLevelStart={4}>{turn.answer}</Markdown>
                          </section>
                        ) : turn.status === 'running' ? (
                          <Spinner label="Thinking…" />
                        ) : null}
                        {turn.status === 'cancelled' && !turn.error && (
                          <Text type="supporting" color="secondary">
                            Cancelled
                          </Text>
                        )}
                        {turn.error && (
                          <Text type="supporting" role="alert" className="activity-error">
                            {turn.error}
                          </Text>
                        )}
                      </VStack>
                    ))}
                  </VStack>
                )}

                {ready && !recordRunning && (
                  <HStack gap={2} vAlign="center">
                    <StackItem size="fill">
                      <TextInput
                        label={`Follow-up for ${record.question}`}
                        isLabelHidden
                        placeholder="Ask a follow-up…"
                        width="100%"
                        value={followUpDraft}
                        isDisabled={sendingFollowUp}
                        onChange={value => setFollowUps(prev => ({...prev, [record.id]: value}))}
                        onEnter={() => void askQuestion(followUpDraft, record.id)}
                      />
                    </StackItem>
                    <Button
                      size="sm"
                      variant="secondary"
                      label={sendingFollowUp ? 'Asking…' : 'Ask'}
                      isDisabled={!canAskBtw(snapshot, followUpDraft) || sendingFollowUp}
                      onClick={() => void askQuestion(followUpDraft, record.id)}
                    />
                  </HStack>
                )}
              </Card>
            );
          })}
        </VStack>
      )}
    </section>
  );
}
