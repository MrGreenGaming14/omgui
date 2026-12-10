import {memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject} from 'react';
import {createPortal} from 'react-dom';
import {Button} from '@astryxdesign/core/Button';
import {ChatComposer, ChatLayout, ChatMessage, ChatMessageBubble, ChatMessageList} from '@astryxdesign/core/Chat';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, Layout, LayoutContent, LayoutHeader, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Heading, Text} from '@astryxdesign/core/Text';
import type {HarnessChoice, Transcript} from '../shared/api';
import {MessageContent} from './ConversationContent';
import {DecisionCard} from './DecisionCard';
import type {Tile} from './tiling/model';
import {SessionControls} from './SessionControls';
import {LiveVoice} from './LiveVoice';
import {PastedImage} from './PastedImage';
import {ImageInspector} from './ImageInspector';
import {pasteLimit, type Draft} from './promptDraft';
import {harnessConfigLocation, harnessRecovery} from './harnessRecovery';

interface TranscriptRead {
  id: string | null;
  data?: Transcript;
  error?: boolean;
  revision?: number;
}

function sameTranscript(previous: Transcript, next: Transcript) {
  return previous.working === next.working && previous.status === next.status
    && previous.messages.length === next.messages.length
    && previous.messages.every((message, index) => {
      const other = next.messages[index];
      return message.id === other.id && message.role === other.role && message.text === other.text
        && message.images?.length === other.images?.length
        && (!message.images || message.images.every((image, i) =>
          image.key === other.images![i].key && image.label === other.images![i].label));
    })
    && JSON.stringify(previous.decisions) === JSON.stringify(next.decisions);
}

function useTranscript(id: string | null, revision: number, sending: boolean) {
  const [read, setRead] = useState<TranscriptRead>(() => ({id}));
  const current: TranscriptRead = read.id === id ? read : {id};
  if (current !== read) setRead(current);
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
          if (previous.id !== session) return previous;
          const changed = !previous.data || !sameTranscript(previous.data, data);
          return !changed && !previous.error && previous.revision === revision
            ? previous : {id: session, data: changed ? data : previous.data, revision};
        });
      } catch {
        if (!cancelled) setRead(previous => previous.id !== session || previous.error && previous.revision === revision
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
  return current;
}

const Message = memo(function Message({sessionId, role, text, images}:
  Transcript['messages'][number] & {sessionId: string}) {
  if (role === 'user') {
    return (
      <ChatMessage sender="user">
        <ChatMessageBubble className="user-bubble">
          {text && <MessageContent role={role} text={text} />}
          {images && images.length > 0 && <HStack gap={2} wrap="wrap" vAlign="center">
            {images.map(({key, label}, index) => key
              ? <ImageInspector key={key} label={`Open ${label.toLowerCase()}`} alt={label}
                  load={() => window.omgui.sentImage(sessionId, key)} />
              : <Text key={index}>{label} unavailable</Text>)}
          </HStack>}
        </ChatMessageBubble>
      </ChatMessage>
    );
  }
  if (role === 'assistant') {
    return <ChatMessage sender="assistant"><MessageContent sessionId={sessionId} role={role} text={text} /></ChatMessage>;
  }
  return <MessageContent role={role} text={text} />;
});

interface NewSession {
  harnesses: HarnessChoice[] | null;
  harness: string;
  loadFailed: boolean;
  starting: boolean;
  chooseHarness: (harness: string) => void;
  retryHarnesses: () => void;
  start: (sendDraft: boolean) => void;
}

interface ConversationOptions {
  id: string | null;
  title: string;
  project?: string | null;
  harness?: string | null;
  waiting: boolean;
  draft: Draft;
  updateDraft: (draft: Draft) => void;
  pasteError: (message: string | undefined) => void;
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

type ComposerProps = {
  options: Pick<ConversationOptions, 'id' | 'harness' | 'draft' | 'updateDraft'
    | 'pasteError' | 'error' | 'newSession' | 'send' | 'interrupt' | 'interrupting' | 'revision'>;
  canStart: boolean;
  canSend: boolean;
  working: boolean;
  readRevision?: number;
  editor: RefObject<HTMLTextAreaElement | null>;
};

function Composer({options, editor, working, canStart: cliReady, canSend: sendAllowed, readRevision}: ComposerProps) {
  const {id, harness, draft, updateDraft, error, newSession, send, interrupt, interrupting, revision} = options;
  const shortcuts = useId();
  const recovery = useMemo(() => !id && newSession.harnesses ? harnessRecovery(newSession.harnesses) : null,
    [id, newSession.harnesses]);
  const recoveryRows = useMemo(() => recovery?.size ? Array.from(recovery) : null, [recovery]);
  const [modelReady, setModelReady] = useState(false);
  const canStart = cliReady && (newSession.harness !== 'omp' || modelReady);
  const canSend = sendAllowed && (id !== null || canStart);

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

  return (
    <VStack gap={2} className="composer-area">
      {!id && (
        <HStack gap={2} vAlign="center" wrap="wrap">
          <select className="harness-picker" aria-label="Harness" value={newSession.harness}
            disabled={!newSession.harnesses?.length || newSession.starting || newSession.loadFailed}
            onChange={event => newSession.chooseHarness(event.target.value)}>
            {!newSession.harness && <option value="" disabled>{newSession.loadFailed ? 'Harnesses unavailable' : newSession.harnesses ? 'No harnesses available' : 'Loading harnesses…'}</option>}
            {newSession.harnesses?.map(({id, unavailableReason}) => (
              <option key={id} value={id} disabled={unavailableReason !== null}>
                {unavailableReason === null ? id : `${id} · ${recovery?.get(id)?.reason ?? 'Unavailable'}`}
              </option>
            ))}
          </select>
          <Button label="Start session" variant="secondary" size="sm" isDisabled={!canStart} onClick={() => newSession.start(false)} />
          {(newSession.loadFailed || recoveryRows || (newSession.harnesses && !newSession.harness))
            && <Button label="Retry harnesses" variant="secondary" size="sm" isDisabled={newSession.starting}
              onClick={newSession.retryHarnesses} />}
        </HStack>
      )}
      {recoveryRows && (
        <details>
          <summary>Fix unavailable harnesses</summary>
          <VStack isScrollable gap={2} paddingBlock={2} tabIndex={0} role="region" aria-label="Harness recovery"
            style={{maxBlockSize: '35dvh', overflowWrap: 'anywhere'}}>
            <Text as="p" type="supporting">
              After a change, select <strong>Retry harnesses</strong>. If you changed PATH itself, relaunch OMGUI
              so it inherits the change. Harness detection does not verify model setup or provider sign-in.
            </Text>
            {recoveryRows.some(([, row]) => row.executableKey) && (
              <Text as="p" type="supporting">
                {harnessConfigLocation(navigator.platform)} In that TOML file, set the key listed for your harness
                under <code>[harness.executables]</code> to the quoted absolute executable path, or remove its override
                to use PATH. If creating the file, put <code>version = 1</code> at the top.
              </Text>
            )}
            <VStack as="ul" gap={2} style={{listStyle: 'none', margin: 0, padding: 0}}>
              {recoveryRows.map(([harnessId, {label, reason, action, executableKey}]) => (
                <VStack as="li" key={harnessId} gap={0}>
                  <Text as="p" type="supporting"><strong>{label}</strong> · {reason}</Text>
                  <Text as="p" type="supporting" color="secondary">{action}{executableKey &&
                    <> TOML key: <code>{executableKey}</code> under <code>[harness.executables]</code>.</>}</Text>
                </VStack>
              ))}
            </VStack>
          </VStack>
        </details>
      )}
      <HStack gap={1} vAlign="center" wrap="wrap">
        <SessionControls session={id} harness={id ? harness ?? null : newSession.harness || null}
          onModelReady={setModelReady} chooseProjectModel={cliReady ? () => newSession.start(false) : undefined} />
      </HStack>
      {error && <Text role="alert" type="supporting" className="action-error">{error}</Text>}
      {draft.images.length > 0 && <VStack gap={1} className="composer-images" aria-label="Pasted images">
        {draft.images.map((file, index) => <PastedImage key={index} file={file} number={index + 1}
          remove={() => {
            updateDraft({...draft, images: draft.images.filter((_, position) => position !== index)});
            options.pasteError(undefined);
          }} />)}
      </VStack>}
      <ChatComposer
        onSubmit={sendDraft}
        value={draft.text}
        elevation="none"
        className="conversation-composer"
        input={
          <textarea
            ref={editor}
            aria-label="Message"
            aria-describedby={shortcuts}
            className="composer-input"
            placeholder={working ? 'Draft your next message…' : harness ? `Ask ${harness} anything…` : 'Ask anything…'}
            enterKeyHint="send"
            rows={2}
            value={draft.text}
            onChange={event => updateDraft({...draft, text: event.target.value})}
            onPaste={event => {
              const files = Array.from(event.clipboardData.files).filter(file => file.type === 'image/png');
              if (!files.length) return; // Keep the browser's ordinary text paste and selection handling.
              event.preventDefault();
              const warning = pasteLimit(draft.images, files);
              options.pasteError(warning);
              if (!warning) updateDraft({...draft, images: [...draft.images, ...files]});
            }}
            onKeyDown={onEditorKey}
          />
        }
        footerActions={
          <HStack gap={2} vAlign="center" className="composer-meta">
            {harness && id && <Text type="supporting" color="secondary" maxLines={1}>{harness}</Text>}
            <Text type="supporting" color="secondary" id={shortcuts} className="composer-shortcuts">Shift+Enter for a new line</Text>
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
  );
}

function ReadError({retry}: {retry: () => void}) {
  return (
    <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap" className="transcript-error">
      <Text role="alert" type="supporting">Could not load the conversation.</Text>
      <Button label="Retry conversation" size="sm" variant="secondary" onClick={retry} />
    </HStack>
  );
}

// Match ChatLayout's default threshold for resuming follow at the bottom.
const followThreshold = 10;

function useTranscriptScroll(id: string | null, ready: boolean, positions: Map<string, number>) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const scroller = ref.current;
    if (!id || !ready || !scroller) return;
    const saved = positions.get(id);
    let lastTop = scroller.scrollTop;
    let restore: ResizeObserver | undefined;
    const remember = () => {
      if (restore || !scroller.clientHeight) return;
      const {clientHeight, scrollHeight, scrollTop} = scroller;
      if (scrollHeight - clientHeight - scrollTop <= followThreshold) positions.delete(id);
      // Don't save intermediate positions while Astryx is following new content.
      else if (scrollTop < lastTop || positions.has(id)) positions.set(id, scrollTop);
      lastTop = scrollTop;
    };
    const jumpToLatest = (event: MouseEvent) => {
      if (!(event.target as Element).closest('.astryx-chat-layout-scroll-button button')) return;
      // A switch during Astryx's jump animation should still return to latest.
      restore?.disconnect();
      restore = undefined;
      positions.delete(id);
      lastTop = scroller.scrollTop;
    };
    if (saved !== undefined) {
      // ChatLayout positions at latest on mount (rAF) and on the list's first
      // resize. Observe after the list so the restore follows both writes,
      // and Astryx sees the upward scroll and stops following on its own.
      restore = new ResizeObserver(() => {
        if (!scroller.clientHeight) return;
        restore?.disconnect();
        restore = undefined;
        lastTop = scroller.scrollTop;
        scroller.scrollTo({top: saved, behavior: 'instant'});
        remember();
      });
      restore.observe(scroller);
    }
    scroller.addEventListener('scroll', remember, {passive: true});
    scroller.addEventListener('click', jumpToLatest, true);
    return () => {
      restore?.disconnect();
      scroller.removeEventListener('scroll', remember);
      scroller.removeEventListener('click', jumpToLatest, true);
    };
  }, [id, ready, positions]);
  return ref;
}

type ChatProps = {
  options: Pick<ConversationOptions, 'title' | 'project' | 'compactNav' | 'compactNew' | 'retry'>;
  read: TranscriptRead;
  shown: boolean;
  positions: Map<string, number>;
  needsInput: boolean;
  status?: string;
  composer?: ReactNode;
  decisions?: ReactNode;
};

function Conversation({options, read, shown, positions, needsInput, status, composer, decisions}: ChatProps) {
  const {title, project, compactNav, compactNew, retry} = options;
  const {id, data, error: readFailed} = read;
  const working = data?.working ?? false;
  const context = project?.trim() || 'Local workspace';
  const emptyState = id ? (
    <VStack gap={2} hAlign="center" className="chat-empty">
      {data
        ? <Text color="secondary" role="status">{working ? 'Waiting for the first message…' : 'No messages yet'}</Text>
        : <Spinner label="Loading conversation…" />}
    </VStack>
  ) : (
    <VStack gap={2} hAlign="center" className="chat-empty">
      <Heading level={2}>What should we work on?</Heading>
      <Text color="secondary">Choose a harness and a working folder to start a local session.</Text>
    </VStack>
  );
  const messages = data?.messages;
  const scroll = useTranscriptScroll(id, shown && Boolean(messages?.length), positions);
  const messageRows = useMemo(() => id && messages?.map(message => (
    <Message key={`${id}:${message.id}`} sessionId={id} {...message} />
  )), [id, messages]);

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
          ref={scroll}
          className="chat-layout"
          density="balanced"
          emptyState={emptyState}
          composer={composer}
        >
          {messages?.length || decisions || readFailed ? (
            <ChatMessageList align="top" gap={4} aria-label="Transcript" isStreaming={working && !needsInput}>
              {readFailed && <ReadError retry={retry} />}
              {messageRows}
              {decisions}
            </ChatMessageList>
          ) : null}
        </ChatLayout>
      </LayoutContent>
    } />
  );
}

// The same live controls can move between Chat and separate tiles without
// remounting the textarea or discarding a decision's form/submission state.
function usePaneSlot(onAttach?: () => void) {
  const [host] = useState(() => document.createElement('div'));
  const attach = useCallback((slot: HTMLDivElement | null) => {
    if (!slot) return;
    slot.appendChild(host);
    onAttach?.();
    return () => {
      if (host.parentNode === slot) host.remove();
    };
  }, [host, onAttach]);
  return {host, attach};
}

export function useConversationTiles(options: ConversationOptions) {
  const {id, revision, sending, waiting, newSession, draft, focusRequest, answer, onSettled} = options;
  const read = useTranscript(id, revision, sending);
  // Per-workspace and in memory only; no transcript data is retained here.
  const [positions] = useState(() => new Map<string, number>());
  const {data, error: readFailed, revision: readRevision} = read;
  const working = data?.working ?? false;
  const lastTurn = useRef<{id: string | null; working: boolean}>(null);
  useEffect(() => {
    if (!data) return;
    if (lastTurn.current?.id === id && lastTurn.current.working && !working) onSettled();
    lastTurn.current = {id, working};
  }, [id, data, working, onSettled]);

  const decisions = data?.decisions;
  const needsInput = Boolean(decisions?.length || (!data && waiting));
  const starting = !id && newSession.starting;
  const canStart = Boolean(newSession.harness && !newSession.starting && !newSession.loadFailed);
  const canSend = Boolean((draft.text.trim() || draft.images.length) && (id
    ? data && readRevision === revision && !readFailed && !working && !needsInput && !sending
    : canStart));
  const status = starting ? 'Starting…' : needsInput ? 'Needs you'
    : (working || sending) ? (working && data?.status.trim() || 'Working…') : data?.status.trim();
  const editor = useRef<HTMLTextAreaElement>(null);
  const requestedFocus = useRef(0);
  const focusedRequest = useRef(0);
  const requestEditorFocus = useCallback(() => {
    const input = editor.current;
    const request = requestedFocus.current;
    if (!input?.isConnected || request === focusedRequest.current) return;
    input.ownerDocument.defaultView?.requestAnimationFrame(() => {
      if (!input.isConnected || request !== requestedFocus.current || request === focusedRequest.current) return;
      focusedRequest.current = request;
      input.focus({preventScroll: true});
    });
  }, []);
  useLayoutEffect(() => {
    requestedFocus.current = focusRequest;
    requestEditorFocus();
  }, [focusRequest, requestEditorFocus]);

  const composer = usePaneSlot(requestEditorFocus);
  const decision = usePaneSlot();
  const decisionSlot = decisions?.length ? <div className="decision-slot" ref={decision.attach} /> : null;
  const portals = (
    <>
      {createPortal(<Composer options={options} working={working} canStart={canStart}
        canSend={canSend} readRevision={readRevision} editor={editor} />, composer.host)}
      {decisions?.length ? createPortal(decisions.map(item => (
        <DecisionCard key={item.id} decision={item} onAnswer={(values, reason) => answer(item.id, values, reason)} />
      )), decision.host, id) : null}
    </>
  );

  function renderTile(tile: Exclude<Tile, 'sidebar'>, visible: ReadonlySet<Tile>, detached: boolean) {
    const composerSlot = <>
      <section ref={composer.attach} />
      {!detached && <LiveVoice session={id} />}
    </>;
    // A visited tile can be parked in an offscreen grid mount. It should
    // never take the shared controls away from their visible destination.
    const shown = visible.has(tile);
    switch (tile) {
      case 'chat':
        return <Conversation key={id} options={options} read={read} shown={shown} positions={positions}
          needsInput={needsInput} status={status}
          composer={shown && !visible.has('composer') ? composerSlot : undefined}
          decisions={shown && !visible.has('decisions') ? decisionSlot : undefined} />;
      case 'composer':
        return (
          <section className="standalone-composer" aria-label="Session composer">
            <Text type="supporting" color="secondary" maxLines={1} className="pane-session-title">{options.title}</Text>
            {shown && (
              <>
                {readFailed && !visible.has('chat') && !visible.has('decisions') && <ReadError retry={options.retry} />}
                {composerSlot}
              </>
            )}
          </section>
        );
      case 'decisions':
        return (
          <section className="standalone-decisions" aria-label="Pending decisions">
            <VStack gap={3}>
              <Heading level={2}>Pending decisions</Heading>
              <Text type="supporting" color="secondary" maxLines={1}>{options.title}</Text>
              {shown && (
                <>
                  {readFailed && !visible.has('chat') && <ReadError retry={options.retry} />}
                  {decisionSlot ?? (!readFailed && (id && !data
                    ? <Spinner label="Loading decisions…" />
                    : <Text color="secondary" role="status">No pending decisions.</Text>))}
                </>
              )}
            </VStack>
          </section>
        );
    }
  }

  return {renderTile, portals};
}
