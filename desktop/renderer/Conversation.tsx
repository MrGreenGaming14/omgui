import {memo, useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {ChatComposer, ChatLayout, ChatMessage, ChatMessageBubble, ChatMessageList} from '@astryxdesign/core/Chat';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, Layout, LayoutContent, LayoutHeader, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Heading, Text} from '@astryxdesign/core/Text';
import type {Transcript} from '../shared/api';
import {MessageContent} from './ConversationContent';
import {DecisionCard} from './DecisionCard';

interface TranscriptRead {
  data?: Transcript;
  error?: boolean;
  revision?: number;
}

function sameTranscript(previous: Transcript, next: Transcript) {
  return previous.working === next.working && previous.status === next.status
    && previous.messages.length === next.messages.length
    && previous.messages.every((message, index) => {
      const other = next.messages[index];
      return message.id === other.id && message.role === other.role && message.text === other.text;
    })
    && JSON.stringify(previous.decisions) === JSON.stringify(next.decisions);
}

function useTranscript(id: string | null, revision: number, sending: boolean) {
  const [read, setRead] = useState<TranscriptRead>({});
  useEffect(() => {
    if (!id) return;
    const session = id;
    let cancelled = false;
    let inFlight = false;
    let timer: number | undefined;
    async function refresh() {
      if (cancelled || inFlight) return;
      clearTimeout(timer);
      inFlight = true;
      let working = sending;
      try {
        const data = await window.omgui.transcript(session);
        working ||= data.working;
        if (!cancelled) setRead(previous => {
          const changed = !previous.data || !sameTranscript(previous.data, data);
          return !changed && !previous.error && previous.revision === revision
            ? previous : {data: changed ? data : previous.data, revision};
        });
      } catch {
        if (!cancelled) setRead(previous => previous.error && previous.revision === revision
          ? previous : {...previous, error: true, revision});
      } finally {
        inFlight = false;
        if (!cancelled) timer = window.setTimeout(refresh, document.hidden ? 5000 : working ? 400 : 2500);
      }
    }
    void refresh();
    window.addEventListener('focus', refresh);
    return () => {
      cancelled = true;
      clearTimeout(timer);
      window.removeEventListener('focus', refresh);
    };
  }, [id, revision, sending]);
  return read;
}

const Message = memo(function Message({role, text}: {role: string; text: string}) {
  if (role === 'user') {
    return (
      <ChatMessage sender="user">
        <ChatMessageBubble className="user-bubble"><MessageContent role={role} text={text} /></ChatMessageBubble>
      </ChatMessage>
    );
  }
  if (role === 'assistant') {
    return <ChatMessage sender="assistant"><MessageContent role={role} text={text} /></ChatMessage>;
  }
  return <MessageContent role={role} text={text} />;
});

interface NewSession {
  harnesses: string[] | null;
  harness: string;
  loadFailed: boolean;
  starting: boolean;
  chooseHarness: (harness: string) => void;
  retryHarnesses: () => void;
  start: (sendDraft: boolean) => void;
}

interface ConversationProps {
  id: string | null;
  title: string;
  project?: string | null;
  harness?: string | null;
  waiting: boolean;
  draft: string;
  updateDraft: (draft: string) => void;
  focusRequest: number;
  revision: number;
  sending: boolean;
  interrupting: boolean;
  error?: string;
  newSession: NewSession;
  compactNav?: ReactNode;
  compactNew?: ReactNode;
  send: () => void;
  interrupt: () => void;
  answer: (decisionId: string, values: string[], reason: string) => Promise<void>;
  retry: () => void;
  onSettled: () => void;
}

export function Conversation({id, title, project, harness, waiting, draft, updateDraft,
  focusRequest, revision, sending, interrupting, error, newSession, compactNav, compactNew,
  send, interrupt, answer, retry, onSettled}: ConversationProps) {
  const editor = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    if (!focusRequest) return;
    const frame = requestAnimationFrame(() => editor.current?.focus({preventScroll: true}));
    return () => cancelAnimationFrame(frame);
  }, [focusRequest]);

  const {data, error: readFailed, revision: readRevision} = useTranscript(id, revision, sending);
  const working = data?.working ?? false;
  const wasWorking = useRef(false);
  useEffect(() => {
    if (data && wasWorking.current && !working) onSettled();
    if (data) wasWorking.current = working;
  }, [data, working, onSettled]);
  const needsInput = (data?.decisions.length ?? 0) > 0 || (!data && waiting);
  const starting = !id && newSession.starting;
  const canStart = Boolean(newSession.harness && !newSession.starting && !newSession.loadFailed);
  const canSend = Boolean(draft.trim() && (id
    ? data && readRevision === revision && !readFailed && !working && !needsInput && !sending
    : canStart));
  const status = starting ? 'Starting…' : needsInput ? 'Needs you'
    : (working || sending) ? (working && data?.status.trim() || 'Working…') : data?.status.trim();
  const context = project?.trim() || 'Local workspace';

  function sendDraft() {
    if (!canSend) return;
    editor.current?.focus({preventScroll: true});
    if (id) send();
    else newSession.start(true);
  }

  function onEditorKey(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.key !== 'Enter' || event.shiftKey || event.ctrlKey || event.metaKey || event.altKey
      || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    event.preventDefault();
    if (!event.repeat) sendDraft();
  }

  const emptyState = id ? (
    readFailed ? null : (
      <VStack gap={2} hAlign="center" className="chat-empty">
        {data
          ? <Text color="secondary" role="status">{working ? 'Waiting for the first message…' : 'No messages yet'}</Text>
          : <Spinner label="Loading conversation…" />}
      </VStack>
    )
  ) : (
    <VStack gap={2} hAlign="center" className="chat-empty">
      <Heading level={2}>What should we work on?</Heading>
      <Text color="secondary">Choose a harness and a working folder to start a local session.</Text>
    </VStack>
  );
  const messages = data?.messages;
  const messageRows = useMemo(() => messages?.map(({id: messageId, role, text}) => (
    <Message key={messageId} role={role} text={text} />
  )), [messages]);
  const decisions = data?.decisions;
  const hasMessages = Boolean(messages?.length || decisions?.length);
  const readError = readFailed && (
    <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap" className="transcript-error">
      <Text role="alert" type="supporting">Could not load the conversation.</Text>
      <Button label="Retry conversation" size="sm" variant="secondary" onClick={retry} />
    </HStack>
  );

  return (
    <Layout height="fill" role="main" padding={0} className="conversation" header={
      <LayoutHeader hasDivider padding={0} className="chat-header">
        <HStack gap={3} vAlign="center" className="chat-header-row">
          {compactNav}
          <StackItem size="fill" className="chat-details">
            <VStack gap={0}>
              <Heading level={1} className="chat-title" maxLines={1}>{title}</Heading>
              <Text type="supporting" color="secondary" maxLines={1}>{context}</Text>
            </VStack>
          </StackItem>
          {status && (
            <Text type="supporting" color="secondary" role="status" className="chat-status"
              data-tone={needsInput ? 'waiting' : status === 'Error' ? 'error' : undefined}>{status}</Text>
          )}
          {compactNew}
        </HStack>
      </LayoutHeader>
    } content={
      <LayoutContent padding={0} isScrollable={false} className="chat-content">
        <ChatLayout
          className="chat-layout"
          density="balanced"
          emptyState={emptyState}
          composer={
            <VStack gap={2} className="composer-area">
              {!id && (
                <HStack gap={2} vAlign="center" wrap="wrap">
                  <select className="harness-picker" aria-label="Harness" value={newSession.harness}
                    disabled={!newSession.harnesses?.length || starting || newSession.loadFailed}
                    onChange={event => newSession.chooseHarness(event.target.value)}>
                    {!newSession.harnesses?.length && <option value="">{newSession.loadFailed ? 'Harnesses unavailable' : newSession.harnesses ? 'No harnesses available' : 'Loading harnesses…'}</option>}
                    {newSession.harnesses?.map(option => <option key={option} value={option}>{option}</option>)}
                  </select>
                  {newSession.loadFailed || newSession.harnesses?.length === 0
                    ? <Button label="Retry harnesses" variant="secondary" size="sm" onClick={newSession.retryHarnesses} />
                    : <Button label="Start session" variant="secondary" size="sm" isDisabled={!canStart} onClick={() => newSession.start(false)} />}
                </HStack>
              )}
              {error && <Text role="alert" type="supporting" className="action-error">{error}</Text>}
              <ChatComposer
                onSubmit={sendDraft}
                value={draft}
                elevation="none"
                className="conversation-composer"
                input={
                  <textarea
                    ref={editor}
                    aria-label="Message"
                    aria-describedby="composer-shortcuts"
                    className="composer-input"
                    placeholder={working ? 'Draft your next message…' : harness ? `Ask ${harness} anything…` : 'Ask anything…'}
                    enterKeyHint="send"
                    rows={2}
                    value={draft}
                    onChange={event => updateDraft(event.target.value)}
                    onKeyDown={onEditorKey}
                  />
                }
                footerActions={
                  <HStack gap={2} vAlign="center" className="composer-meta">
                    {harness && id && <Text type="supporting" color="secondary" maxLines={1}>{harness}</Text>}
                    <Text type="supporting" color="secondary" id="composer-shortcuts" className="composer-shortcuts">Shift+Enter for a new line</Text>
                  </HStack>
                }
                sendButton={working ? (
                  <Button label="Interrupt" tooltip="Interrupt" variant="secondary" size="sm" isIconOnly
                    isDisabled={interrupting || readRevision !== revision} icon={<Icon icon="stop" size="sm" />} onClick={() => {
                      editor.current?.focus({preventScroll: true});
                      interrupt();
                    }} />
                ) : (
                  <Button label="Send" tooltip="Send" variant="primary" size="sm" isIconOnly
                    isDisabled={!canSend} icon={<Icon icon="arrowUp" size="sm" />} onClick={sendDraft} />
                )}
              />
            </VStack>
          }
        >
          {hasMessages || readFailed ? (
            <ChatMessageList align="top" gap={4} aria-label="Transcript" isStreaming={working && !needsInput}>
              {readError}
              {messageRows}
              {decisions?.map(decision => (
                <DecisionCard key={decision.id} decision={decision} onAnswer={(values, reason) => answer(decision.id, values, reason)} />
              ))}
            </ChatMessageList>
          ) : null}
        </ChatLayout>
      </LayoutContent>
    } />
  );
}
