import {memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type KeyboardEvent, type ReactNode, type RefObject, type SVGProps} from 'react';
import {createPortal} from 'react-dom';
import {Button} from '@astryxdesign/core/Button';
import {ChatComposer, ChatLayout, ChatMessage, ChatMessageBubble, ChatMessageList, ChatSystemMessage} from '@astryxdesign/core/Chat';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {useClipboard} from '@astryxdesign/core/hooks';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, Layout, LayoutContent, LayoutHeader, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Heading, Text} from '@astryxdesign/core/Text';
import {Token} from '@astryxdesign/core/Token';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';
import type {HarnessChoice, Transcript} from '../shared/api';
import type {BusySendMode} from '../shared/preferences';
import {describePromptFileType, formatFileSize} from '../shared/promptFiles';
import {pngSize} from '../shared/png';
import type {VoiceTurn} from '../shared/voice';
import {MessageContent} from './ConversationContent';
import {DecisionCards} from './DecisionCard';
import type {Tile} from './tiling/model';
import {SessionControls} from './SessionControls';
import {LiveVoice} from './LiveVoice';
import {createVoiceTranscriptStore, voiceAnchors, type VoiceBlock, type VoiceTranscriptStore} from './liveVoiceTranscript';
import {PastedImage} from './PastedImage';
import {ImageInspector} from './ImageInspector';
import {activeImages, addFiles, changeDraftText, hasDraftContent, imageColor, imageTokens, isPngFile, pasteImages, removeFile, removeImage, unavailableOmpSessionCommand, type Draft} from './promptDraft';
import type {DraftStore} from './draftStore';
import {harnessConfigLocation, harnessRecovery} from './harnessRecovery';
import {ComposerTextarea} from './ComposerTextarea';
import {commandSuggestions, completionInsertion, sameCompletion, slashCompletion, type CompletionToken} from './composerCompletion';
import {mentionCompletion, mentionTrigger, projectMention, useProjectSuggestions} from './composerMentions';
import {useComposerSuggestions, type ComposerSuggestion} from './ComposerSuggestions';
import './composerSuggestions.css';
import {AttachFiles} from './AttachImages';
import {FolderIcon} from './SidebarIcons';
import {latestToolPreviewId, sameTranscript} from './transcriptModel';
import {ComposerStatus} from './ComposerStatus';
import {useConversationFind} from './ConversationFind';
import {copyTranscriptMath} from './transcriptMathCopy';

type Todo = NonNullable<Transcript['todos']>[number];

const todoStatus: Record<Todo['state'], string> = {
  pending: 'Pending',
  in_progress: 'In progress',
  done: 'Done',
  blocked: 'Blocked',
  cancelled: 'Cancelled',
};

const SessionTodos = memo(function SessionTodos({todos}: {todos: Transcript['todos']}) {
  if (!todos?.length) return null;

  const done = todos.reduce((count, todo) => count + Number(todo.state === 'done'), 0);
  return (
    <details className="session-todos" open>
      <summary>
        <Text type="supporting" weight="semibold">Session todos</Text>
        <Text type="supporting" color="secondary"> · {done} of {todos.length} done</Text>
      </summary>
      <ul className="todo-list" aria-label="Session todos" role="list">
        {todos.map(({id, text, state, phase}) => (
          <li key={id}>
            <Text as="p" type="supporting">{text}</Text>
            <Text as="p" type="supporting" color="secondary">
              <Text type="inherit" className="todo-status" data-state={state}>{todoStatus[state]}</Text>
              {phase && <> · Phase: {phase}</>}
            </Text>
          </li>
        ))}
      </ul>
    </details>
  );
});

interface TranscriptRead {
  id: string | null;
  data?: Transcript;
  error?: string;
  revision?: number;
  startedAt?: number;
}

function useTranscript(id: string | null, revision: number, sending: boolean) {
  const [read, setRead] = useState<TranscriptRead>(() => ({id}));
  // The projection does not expose turn timestamps. Remember when we first
  // observed this prompt running so reselecting its session does not reset it.
  const [starts] = useState(() => new Map<string, {prompt: string | undefined; at: number}>());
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
        if (!cancelled) {
          let lastPrompt: string | undefined;
          for (let index = data.messages.length - 1; index >= 0; index--) {
            const message = data.messages[index];
            if (message.role !== 'user') continue;
            lastPrompt = message.id;
            break;
          }
          let startedAt: number | undefined;
          if (data.working) {
            const start = starts.get(session);
            if (start && start.prompt === lastPrompt) {
              startedAt = start.at;
            } else {
              startedAt = performance.now();
              starts.set(session, {prompt: lastPrompt, at: startedAt});
            }
          } else {
            starts.delete(session);
          }
          setRead(previous => {
            if (previous.id !== session) return previous;
            const changed = !previous.data || !sameTranscript(previous.data, data);
            return !changed && !previous.error && previous.revision === revision
              ? previous : {id: session, data: changed ? data : previous.data, revision, startedAt};
          });
        }
      } catch (error) {
        const message = error instanceof Error && error.message ? error.message : 'The desktop service did not respond.';
        if (!cancelled) setRead(previous => previous.id !== session || previous.error === message && previous.revision === revision
          ? previous : {...previous, error: message, revision});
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
  }, [id, revision, sending, starts]);
  return current;
}

export type QueuedAction = 'edit' | 'cancel';

type QueuedControls = {
  queued?: ReadonlyMap<string, {withdrawal?: {action: QueuedAction}}>;
  withdrawQueued: (sessionId: string, rowId: string, action: QueuedAction) => void;
};

function FileChipIcon(props: SVGProps<SVGSVGElement>) {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinejoin="round" {...props}>
    <path d="M6 3h8l4 4v14H6z M14 3v5h4" />
  </svg>;
}

function CopyMessageButton({text}: {text: string}) {
  const {copy, isCopied} = useClipboard({announce: 'Message copied'});
  return <Button label="Copy message" size="sm" variant="ghost"
    icon={<Icon icon={isCopied ? 'check' : 'copy'} size="sm" />}
    onClick={() => void copy(text)} />;
}

const Message = memo(function Message({id, sessionId, role, text, images, files, activity, autoExpandPreview, working, withdrawQueued, withdrawing}:
  Transcript['messages'][number] & {
    sessionId: string; withdrawQueued?: QueuedControls['withdrawQueued']; withdrawing?: boolean;
    autoExpandPreview: boolean; working: boolean;
  }) {
  if (role === 'queued') return (
    <ChatMessage sender="user">
      <ChatMessageBubble className="user-bubble queued-bubble">
        <VStack gap={1}>
          <Text type="supporting" weight="semibold" color="secondary">Queued · Not sent yet</Text>
          {text && <MessageContent role={role} text={text} />}
          {files && files.length > 0 && <HStack gap={1} wrap="wrap" className="sent-files" aria-label="Attached files">
            {files.map((file, index) => (
              <Token key={`${file.name}:${index}`} size="sm" label={file.name}
                icon={<Icon icon={FileChipIcon} size="sm" />}
                endContent={<Text type="supporting" color="secondary">{file.kind} · {formatFileSize(file.bytes)}</Text>} />
            ))}
          </HStack>}
          {withdrawQueued && <HStack gap={1} wrap="wrap">
            <Button label="Edit" aria-label="Edit queued message" size="sm" variant="ghost"
              isDisabled={withdrawing} onClick={() => withdrawQueued(sessionId, id, 'edit')} />
            <Button label="Cancel" aria-label="Cancel queued message" size="sm" variant="ghost"
              isDisabled={withdrawing} onClick={() => withdrawQueued(sessionId, id, 'cancel')} />
          </HStack>}
        </VStack>
      </ChatMessageBubble>
    </ChatMessage>
  );
  if (role === 'user') {
    let parts: ReactNode[] | undefined;
    let numberByIndex: number[] | undefined;
    let end = 0;
    if (images?.length) {
      const numbers = new Set<number>();
      for (const {number, digits, token, start} of imageTokens(text)) {
        if (digits !== String(number)) continue;
        numbers.add(number);
        (parts ??= []).push(text.slice(end, start), <mark key={start} className="composer-image-token"
          data-image-color={imageColor(number)} data-image-number={number}>{token}</mark>);
        end = start + token.length;
      }
      // Files sent from this editor follow first-reference order. If the
      // transcript does not establish a one-to-one mapping, keep native labels.
      if (numbers.size === images.length && images.every(image => image.key)) numberByIndex = [...numbers];
    }
    return (
      <ChatMessage sender="user">
        <ChatMessageBubble className="user-bubble">
          {parts ? <Text as="p" display="block" className="sent-image-text" data-transcript-message="">{parts}{text.slice(end)}</Text>
            : text && <MessageContent role={role} text={text} />}
          {files && files.length > 0 && <HStack gap={1} wrap="wrap" className="sent-files" aria-label="Attached files">
            {files.map((file, index) => (
              <Token key={`${file.name}:${index}`} size="sm" label={file.name}
                icon={<Icon icon={FileChipIcon} size="sm" />}
                endContent={<Text type="supporting" color="secondary">{file.kind} · {formatFileSize(file.bytes)}</Text>} />
            ))}
          </HStack>}
          {images && images.length > 0 && <HStack gap={2} wrap="wrap" vAlign="center">
            {images.map(({key, label}, index) => {
              if (!key) return <Text key={index}>{label} unavailable</Text>;
              const number = numberByIndex?.[index];
              const name = number === undefined ? label : `Image #${number}`;
              const inspector = <ImageInspector key={key} label={`Open ${name.toLowerCase()}`} alt={name}
                load={() => window.omgui.sentImage(sessionId, key).then(bytes => {
                  const size = bytes && pngSize(bytes);
                  return bytes && size ? {bytes, ...size, format: 'PNG' as const} : null;
                })} />;
              return number === undefined ? inspector : <VStack key={key} gap={0} className="sent-image-border"
                data-image-color={imageColor(number)} data-image-number={number}>{inspector}</VStack>;
            })}
          </HStack>}
        </ChatMessageBubble>
      </ChatMessage>
    );
  }
  if (role === 'assistant') {
    return <ChatMessage sender="assistant" metadata={text ? <CopyMessageButton text={text} /> : undefined}>
      <MessageContent sessionId={sessionId} role={role} text={text} />
    </ChatMessage>;
  }
  return <MessageContent sessionId={sessionId} role={role} text={text} activity={activity}
    autoExpandPreview={autoExpandPreview} working={working} />;
});

const VoiceMessage = memo(function VoiceMessage({turn}: {turn: VoiceTurn}) {
  const label = <HStack gap={1} vAlign="center">
    <Icon icon="microphone" size="xsm" />
    <Text type="supporting" color="secondary">{turn.role === 'user' ? 'You · Voice' : 'Assistant · Voice'}</Text>
  </HStack>;
  const text = <Text as="p" display="block" className="voice-message-text" color={turn.isFinal ? 'primary' : 'secondary'}
    data-transcript-message="">{turn.text}</Text>;

  return turn.role === 'user'
    ? <ChatMessage sender="user"><ChatMessageBubble className="user-bubble">
        <VStack gap={0}>{label}{text}</VStack>
      </ChatMessageBubble></ChatMessage>
    : <ChatMessage sender="assistant" name={label}
        metadata={turn.isFinal ? <CopyMessageButton text={turn.text} /> : undefined}>{text}</ChatMessage>;
});

const VoiceHistoryBlock = memo(function VoiceHistoryBlock({block}: {block: VoiceBlock}) {
  return <>
    <ChatSystemMessage variant="divider">Live voice started</ChatSystemMessage>
    {block.turns.map(turn => <VoiceMessage key={`${turn.turn}:${turn.role}`} turn={turn} />)}
    {block.ended && <ChatSystemMessage variant="divider">Live voice ended</ChatSystemMessage>}
  </>;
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

const harnessNames: Record<string, string> = {
  'claude-code': 'Claude Code', codex: 'Codex', opencode: 'OpenCode', acp: 'ACP', antigravity: 'Antigravity',
};

function HarnessPicker({harness, harnesses, loadFailed, starting, chooseHarness, retryHarnesses}: NewSession) {
  const [recoveryOpen, setRecoveryOpen] = useState(false);
  const recovery = useMemo(() => harnesses && harnessRecovery(harnesses), [harnesses]);
  const options = useMemo(() => harnesses?.map(({id, unavailableReason}) => ({
    value: id,
    label: harnessNames[id] ?? id,
    disabled: unavailableReason !== null,
    description: unavailableReason === null ? undefined : 'Unavailable',
  })), [harnesses]);
  const checking = harnesses === null && !loadFailed;
  const status = loadFailed ? 'Could not check harnesses.' : checking ? 'Checking harnesses…' : 'No harnesses available.';
  const recoveryRows = recoveryOpen && recovery?.size ? [...recovery] : null;

  return (
    <>
      {options?.length ? (
        <Selector label="Harness" isLabelHidden size="sm" variant="secondary" placement="below"
          containerClassName="composer-harness" options={options} value={harness} isDisabled={starting || !harness}
          placeholder="No available harness" onChange={chooseHarness} />
      ) : (
        <Text role="status" type="supporting" color="secondary" className={loadFailed ? 'harness-warning' : undefined}>{status}</Text>
      )}
      {(recovery?.size || recoveryOpen) ? (
        <Button label="Harness recovery" tooltip="Harness recovery" variant="ghost" size="sm" isIconOnly={Boolean(harness)}
          aria-haspopup="dialog" icon={<Icon icon="warning" size="sm" />} onClick={() => setRecoveryOpen(true)} />
      ) : !options?.length && !checking && (
        <Button label="Retry harnesses" variant="ghost" size="sm" isDisabled={starting} onClick={retryHarnesses} />
      )}
      {recoveryOpen && (
        <Dialog isOpen onOpenChange={setRecoveryOpen} width="min(90vw, 32rem)">
          <DialogHeader title="Harness recovery" onOpenChange={setRecoveryOpen} />
          <VStack gap={3} paddingBlockStart={3} hAlign="start">
            <Button label="Retry harnesses" size="sm" isLoading={checking} isDisabled={starting} onClick={retryHarnesses} />
            {recoveryRows ? (
              <>
                <VStack as="ul" gap={2} className="harness-recovery-list">
                  {recoveryRows.map(([id, {label, reason, action, executableKey}]) => (
                    <VStack as="li" key={id} gap={1}>
                      <Text weight="semibold">{label}</Text>
                      <Text as="p" type="supporting" wordBreak="break-word">{reason}</Text>
                      <Text as="p" type="supporting" color="secondary" wordBreak="break-word">{action}{executableKey &&
                        <> TOML key: <code>{executableKey}</code> under <code>[harness.executables]</code>.</>}</Text>
                    </VStack>
                  ))}
                </VStack>
                {recoveryRows.some(([, row]) => row.executableKey) && (
                  <Text as="p" type="supporting" color="secondary" wordBreak="break-word">
                    {harnessConfigLocation(navigator.platform)} Under <code>[harness.executables]</code>, set the key
                    listed for your harness to its quoted absolute path, or remove the key to use PATH.
                    If creating the file, put <code>version = 1</code> at the top.
                  </Text>
                )}
                <Text as="p" type="supporting" color="secondary">
                  Relaunch OMGUI if you changed PATH itself. Detection does not check model setup or provider sign-in.
                </Text>
              </>
            ) : (
              <Text role="status" type="supporting" color="secondary">
                {options?.length ? 'All harnesses are available.' : status}
              </Text>
            )}
          </VStack>
        </Dialog>
      )}
    </>
  );
}

interface ConversationOptions extends QueuedControls {
  id: string | null;
  title: string;
  project?: string | null;
  openRules: () => void;
  harness?: string | null;
  waiting: boolean;
  drafts: DraftStore;
  updateDraft: (session: string | null, draft: Draft) => void;
  focusRequest: number;
  editor: RefObject<HTMLTextAreaElement | null>;
  revision: number;
  sending: boolean;
  interrupting: boolean;
  reconnecting: boolean;
  sendFeedback?: {message: string; failed?: boolean};
  newSession: NewSession;
  compactNav?: ReactNode;
  compactNew?: ReactNode;
  busyMessageMode: BusySendMode;
  send: (mode?: BusySendMode, turn?: string) => void;
  sendBlocked: (reason: string) => void;
  interrupt: () => void;
  reconnect: () => void;
  answer: (decisionId: string, values: string[], reason: string) => Promise<void>;
  retry: () => void;
  onSettled: () => void;
}

type SessionContextProps = {
  id: string | null;
  title?: ReactNode;
  project?: string | null;
  harness?: string | null;
  context?: Pick<Transcript, 'cwd' | 'branch' | 'mode'>;
  newSession: NewSession;
  canStart: boolean;
  isSummary?: boolean;
};

function SessionContext({id, title, project, harness, context, newSession, canStart, isSummary = false}: SessionContextProps) {
  const projectName = project?.trim() || (id?.startsWith('peer:') ? 'Remote workspace' : 'Local workspace');
  const harnessLabel = harness ? (harnessNames[harness] ?? harness) : undefined;
  const modeLabel = context?.mode && context.mode !== 'normal'
    ? (context.mode === 'plan' ? 'Plan mode' : context.mode)
    : undefined;
  const showNewControls = !id && !isSummary;

  return (
    <VStack gap={1} className="session-context" aria-label="Session context">
      <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap" className="session-context-primary">
        <HStack gap={2} vAlign="center" wrap="wrap" className="session-context-leading">
          <Text type="supporting" color="secondary" maxLines={1} className="session-context-project">{projectName}</Text>
          {title && <Text type="supporting" color="secondary" aria-hidden="true" className="session-context-separator">/</Text>}
          {title}
        </HStack>
        {(showNewControls || harnessLabel || modeLabel) && (
          <HStack gap={2} vAlign="center" wrap="wrap" className="session-context-trailing">
            {showNewControls ? (
              <>
                <HarnessPicker {...newSession} />
                <Button label="Start session" tooltip="Start without sending your draft" variant="ghost" size="sm"
                  isDisabled={!canStart && !newSession.starting} isLoading={newSession.starting} onClick={() => newSession.start(false)} />
              </>
            ) : (
              harnessLabel && <Token size="sm" label={harnessLabel} className="session-context-harness" />
            )}
            {modeLabel && <Token size="sm" color={context?.mode === 'plan' ? 'yellow' : 'default'} label={modeLabel} className="session-context-mode" />}
          </HStack>
        )}
      </HStack>
      {context?.cwd && (
        <HStack gap={2} vAlign="center" className="session-context-directory">
          <Icon icon={FolderIcon} size="sm" color="secondary" />
          <Text type="supporting" color="secondary" maxLines={1} className="session-context-folder">{context.cwd}</Text>
          {context.branch && <Token size="sm" label={context.branch} className="session-context-branch" />}
        </HStack>
      )}
    </VStack>
  );
}

type ComposerProps = {
  options: Pick<ConversationOptions, 'id' | 'project' | 'harness' | 'drafts' | 'updateDraft'
    | 'openRules' | 'sendBlocked' | 'newSession' | 'busyMessageMode' | 'send' | 'interrupt'>;
  todos?: Transcript['todos'];
  commands?: Transcript['commands'];
  voice: ReactNode;
  voiceTrigger: ReactNode;
  cliReady: boolean;
  canStart: boolean;
  onModelReady: (ready: boolean) => void;
  sendBlock?: string;
  feedback?: ConversationOptions['sendFeedback'];
  sending: boolean;
  working: boolean;
  activeTurn?: string;
  canInterrupt: boolean;
  canEscapeInterrupt: boolean;
  status: ReactNode;
  recovery: ReactNode;
  editor: RefObject<HTMLTextAreaElement | null>;
};

function Composer({options, todos, commands, voice, voiceTrigger, editor, working, activeTurn, cliReady, canStart, onModelReady, sendBlock, feedback, sending, canInterrupt, canEscapeInterrupt, status, recovery}: ComposerProps) {
  const {id, project, harness, drafts, updateDraft, newSession, send, interrupt} = options;
  const isNonlocal = Boolean(id?.startsWith('peer:'));
  const draftSession = useRef(id);
  draftSession.current = id;
  // Only the composer subscribes. Workspace reads the current draft at action time.
  const subscribe = useCallback((notify: () => void) => drafts.subscribe(id, notify), [drafts, id]);
  const getSnapshot = useCallback(() => drafts.getSnapshot(id), [drafts, id]);
  const {draft, error} = useSyncExternalStore(subscribe, getSnapshot);
  type ActiveCompletion = CompletionToken & {kind: 'commands' | 'files'};
  const [completion, setCompletion] = useState<{session: string; token: ActiveCompletion} | null>(null);
  const composingCompletion = useRef(false);
  const canMention = !!id && !!project && !isNonlocal;
  const active = completion?.session === id && !isNonlocal ? completion.token : null;
  const slashQuery = active?.kind === 'commands' && harness === 'omp' ? active.query : undefined;
  const mentionQuery = active?.kind === 'files' && canMention ? active.query : undefined;
  const commandRows = useMemo(() => commands && slashQuery !== undefined ? commandSuggestions(commands, slashQuery) : [], [commands, slashQuery]);
  const fileSuggestions = useProjectSuggestions(id, project, mentionQuery);
  function completionAt(input: HTMLTextAreaElement): ActiveCompletion | null {
    if (!id || isNonlocal || composingCompletion.current || input.ownerDocument.activeElement !== input) return null;
    const {value, selectionStart: start, selectionEnd: end} = input;
    const mention = canMention ? mentionCompletion(value, start, end) : null;
    if (mention) return {...mention, kind: 'files'};
    const slash = harness === 'omp' ? slashCompletion(value, start, end) : null;
    return slash && {...slash, kind: 'commands'};
  }
  function readCompletion(input: HTMLTextAreaElement) {
    const token = completionAt(input);
    setCompletion(current => id && token
      ? current?.session === id && current.token.kind === token.kind && sameCompletion(current.token, token) ? current : {session: id, token}
      : null);
  }
  function replaceDraftText(input: HTMLTextAreaElement, start: number, end: number, value: string) {
    input.setSelectionRange(start, end);
    // Use Chromium's editor operation so the replacement participates in Undo.
    if (!input.ownerDocument.execCommand('insertText', false, value)) {
      input.setRangeText(value, start, end, 'end');
      updateDraft(id, changeDraftText(getSnapshot().draft, input.value));
    }
  }
  function acceptCompletion(row: ComposerSuggestion) {
    const input = editor.current;
    if (!input || !active) return;
    const token = completionAt(input);
    if (!token || token.kind !== active.kind || !sameCompletion(active, token)) return;
    const value = token.kind === 'files' ? projectMention(row.key) : row.label;
    if (!value) return;
    const insert = completionInsertion(input.value, token, value);
    const following = input.value[token.end];
    const end = following === ' ' || following === '\t' ? token.end + 1 : token.end;
    replaceDraftText(input, token.start, end, end === token.end ? insert : insert + following);
    setCompletion(null);
  }
  function startMention() {
    const input = editor.current;
    if (!input) return;
    input.ownerDocument.defaultView?.requestAnimationFrame(() => {
      if (draftSession.current !== id || editor.current !== input) return;
      input.focus({preventScroll: true});
      const {value, selectionStart: start, selectionEnd: end} = input;
      if (!mentionCompletion(value, start, end)) {
        const edit = mentionTrigger(value, start, end);
        replaceDraftText(input, start, end, edit.value);
        input.setSelectionRange(edit.caret, edit.caret);
      }
      readCompletion(input);
    });
  }
  const mentioning = mentionQuery !== undefined;
  const suggestions = useComposerSuggestions({rows: mentioning ? fileSuggestions.rows : commandRows,
    popup: mentioning ? 'files' : commandRows.length ? 'commands' : null,
    status: mentioning ? fileSuggestions.status : undefined, accept: acceptCompletion, dismiss: () => setCompletion(null)});
  const acknowledgement = sending ? 'Sending message…' : !feedback?.failed ? feedback?.message : undefined;
  const shortcuts = useId();
  const promptHarness = harness && (id ? harness : harnessNames[harness] ?? harness);
  const canSubmit = hasDraftContent(draft) && !sending && (id !== null || !newSession.starting);
  const images = useMemo(() => activeImages(draft), [draft]);
  const attachedFiles = draft.files;

  const mode = options.busyMessageMode;
  const alternate = mode === 'queue' ? 'steer' : 'queue';
  const busyHelp = `Enter to ${mode}; Ctrl+Enter to ${alternate}. Steer adds to this turn when supported; Queue sends after it ends.`;
  const sendLabel = !working ? 'Send' : mode === 'queue' ? 'Queue' : 'Steer';
  function sendDraft(override = false) {
    if (!canSubmit) return;
    editor.current?.focus({preventScroll: true});
    const command = harness === 'omp' && !isNonlocal && unavailableOmpSessionCommand(getSnapshot().draft.text);
    if (command) {
      options.sendBlocked(`${command} is not available in the desktop composer.`);
      return;
    }
    const blocked = sendBlock ?? (!id && !canStart ? 'Choose a model for the new session first.' : undefined);
    if (blocked) {
      options.sendBlocked(blocked);
      return;
    }
    if (!id) {
      newSession.start(true);
      return;
    }
    const delivery = working ? (override ? alternate : mode) : undefined;
    if (delivery === 'steer' && !activeTurn) {
      options.sendBlocked('Steer is unavailable for this turn. Use Queue to send after it ends.');
      return;
    }
    send(delivery, delivery === 'steer' ? activeTurn : undefined);
  }

  function onEditorKey(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (suggestions.onKeyDown(event)) return;
    if (event.defaultPrevented || event.metaKey || event.altKey || event.shiftKey
      || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (event.key === 'Escape' && !event.ctrlKey && canEscapeInterrupt) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) interrupt();
      return;
    }
    if (event.key !== 'Enter') return;
    event.preventDefault();
    if (!event.repeat) sendDraft(event.ctrlKey);
  }

  function remove(number: number) {
    const input = editor.current;
    if (!input) return;
    const {selectionStart, selectionEnd, selectionDirection} = input;
    const edit = removeImage(input.value, number, selectionStart, selectionEnd);
    if (!edit) return;
    input.focus({preventScroll: true});
    input.setSelectionRange(edit.start, edit.end);
    // A Chromium editing command keeps deletion/replacement in native undo.
    input.ownerDocument.execCommand(edit.inserted ? 'insertText' : 'delete', false, edit.inserted);
    input.setSelectionRange(edit.selectionStart, edit.selectionEnd, selectionDirection);
    drafts.setError(id, undefined);
  }

  function removeAttachedFile(fileId: number) {
    updateDraft(id, removeFile(getSnapshot().draft, fileId));
    drafts.setError(id, undefined);
  }

  async function attachFiles(selected: File[]): Promise<string | undefined> {
    if (!selected.length) return undefined;
    if (isNonlocal) {
      const message = 'File attachments are only supported in local sessions.';
      drafts.setError(id, message);
      return message;
    }
    const input = editor.current;
    if (!input) return undefined;
    const {value, selectionStart: start, selectionEnd: end} = input;
    const classified = await Promise.all(selected.map(async file => ({file, isPng: await isPngFile(file)})));
    if (draftSession.current !== id || editor.current !== input) return 'The conversation changed. Attach the files again.';
    const pngs = classified.filter(entry => entry.isPng).map(entry => entry.file);
    const others = classified.filter(entry => !entry.isPng).map(entry => entry.file);
    const currentDraft = getSnapshot().draft;
    if (pngs.length && (value !== input.value || start !== input.selectionStart || end !== input.selectionEnd)) {
      const message = 'The draft or selection changed. Attach the images again.';
      drafts.setError(id, message);
      return message;
    }
    const imageResult = pngs.length ? pasteImages(currentDraft, pngs, start, end) : {draft: currentDraft, inserted: ''};
    if (imageResult.warning || !imageResult.draft) {
      drafts.setError(id, imageResult.warning);
      return imageResult.warning;
    }
    const fileResult = others.length ? addFiles(imageResult.draft, others) : {draft: imageResult.draft};
    if (fileResult.warning || !fileResult.draft) {
      drafts.setError(id, fileResult.warning);
      return fileResult.warning;
    }
    drafts.setError(id, undefined);
    input.focus({preventScroll: true});
    if (imageResult.inserted && !input.ownerDocument.execCommand('insertText', false, imageResult.inserted)) {
      input.setRangeText(imageResult.inserted, start, end, 'end');
    }
    updateDraft(id, fileResult.draft);
    return undefined;
  }

  return (
    <VStack gap={2} className="composer-area">
      {id && <SessionTodos key={id} todos={todos} />}
      {error && <Text role="alert" type="supporting" className="action-error">{error}</Text>}
      {recovery}
      {!sending && feedback?.failed && <Text role="alert" type="supporting" className="action-error">{feedback.message}</Text>}
      <ChatComposer
        onSubmit={() => sendDraft()}
        value={draft.text}
        density="compact"
        elevation="none"
        className="conversation-composer"
        input={
          <VStack gap={2}>
            {status}
            <VisuallyHidden role="status">{acknowledgement}</VisuallyHidden>
            {acknowledgement && <Text type="supporting" aria-hidden="true">{acknowledgement}</Text>}
            {images.length > 0 && <HStack gap={2} wrap="wrap" className="composer-images" role="group" aria-label="Pasted images">
              {images.map(({file, number}) => <PastedImage key={number} file={file} number={number} remove={() => remove(number)} />)}
            </HStack>}
            {attachedFiles.length > 0 && <VStack gap={1} className="composer-files">
              <HStack gap={2} wrap="wrap" role="group" aria-label="Attached files">
                {attachedFiles.map(({id: fileId, file}) => (
                  <Token
                    key={fileId}
                    size="sm"
                    label={file.name}
                    icon={<Icon icon={FileChipIcon} size="sm" />}
                    endContent={<Text type="supporting" color="secondary">{describePromptFileType(file.name)} · {formatFileSize(file.size)}</Text>}
                    onRemove={() => removeAttachedFile(fileId)}
                  />
                ))}
              </HStack>
              <Text type="supporting" color="secondary">
                Documents and binary files are shared as local file references; the harness reads them using its tools and permissions.
              </Text>
            </VStack>}
            <div className="composer-suggestion-anchor">
              {suggestions.listbox}
              <ComposerTextarea
                ref={editor}
                aria-label="Message"
                aria-autocomplete={suggestions.controls ? 'list' : undefined}
                aria-controls={suggestions.controls}
                aria-activedescendant={suggestions.activeDescendant}
                aria-describedby={shortcuts}
                aria-keyshortcuts={canEscapeInterrupt ? 'Enter Control+Enter Shift+Enter Escape' : canSubmit ? 'Enter Control+Enter Shift+Enter' : undefined}
                className="composer-input"
                placeholder={working ? `${sendLabel} a message…` : promptHarness ? `Ask ${promptHarness} anything…` : 'Ask anything…'}
                enterKeyHint="send"
                rows={1}
                value={draft.text}
                onChange={event => {
                  updateDraft(id, changeDraftText(getSnapshot().draft, event.currentTarget.value));
                  readCompletion(event.currentTarget);
                }}
                onFocus={event => readCompletion(event.currentTarget)}
                onSelect={event => readCompletion(event.currentTarget)}
                onBlur={() => {
                  composingCompletion.current = false;
                  setCompletion(null);
                }}
                onCompositionStart={() => {
                  composingCompletion.current = true;
                  setCompletion(null);
                }}
                onCompositionEnd={event => {
                  composingCompletion.current = false;
                  readCompletion(event.currentTarget);
                }}
                onPaste={event => {
                  const files = Array.from(event.clipboardData.files);
                  if (!files.length) return; // Ordinary clipboard text stays native.
                  event.preventDefault();
                  void attachFiles(files);
                }}
                onKeyDown={onEditorKey}
              />
            </div>
            {voice}
          </VStack>
        }
        footerActions={(
          <>
            <AttachFiles isNonlocal={isNonlocal} insert={attachFiles} mention={canMention ? startMention : undefined} />
            <SessionControls session={id} harness={id ? harness ?? null : newSession.harness || null}
              onModelReady={onModelReady} chooseProjectModel={!id && cliReady ? () => newSession.start(false) : undefined}
              voiceTrigger={voiceTrigger} />
            <VisuallyHidden id={shortcuts}>Shift+Enter for a new line. While working, {busyHelp}</VisuallyHidden>
          </>
        )}
        sendButton={<HStack gap={1} vAlign="center" wrap="wrap" className="composer-send-actions">
          <Button label="Rules" size="sm" variant="ghost" onClick={options.openRules} />
          {working &&
          <Button label="Interrupt" tooltip="Interrupt" variant="secondary" size="sm" isIconOnly
            isDisabled={!canInterrupt} icon={<Icon icon="stop" size="sm" />} onClick={() => {
              editor.current?.focus({preventScroll: true});
              interrupt();
            }} />}
          <Button label={sendLabel} tooltip={working ? busyHelp : 'Send'} variant="primary" type="button"
            data-omgui-recipe="button.accent" size="sm" isIconOnly={!working}
            isDisabled={!canSubmit} icon={<Icon icon="arrowUp" size="sm" />} onClick={() => sendDraft()} />
        </HStack>}
      />
    </VStack>
  );
}

function ReadError({message, retry}: {message: string; retry: () => void}) {
  return (
    <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap" className="transcript-error">
      <Text role="alert" type="supporting">Could not load the conversation. {message} Retrying automatically.</Text>
      <Button label="Retry conversation" size="sm" variant="secondary" onClick={retry} />
    </HStack>
  );
}

// Match ChatLayout's default threshold for resuming follow at the bottom.
const followThreshold = 10;

function isNearBottom(scroller: HTMLElement) {
  return scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop <= followThreshold;
}

function useTranscriptScroll(id: string | null, ready: boolean, hasComposer: boolean, positions: Map<string, number>) {
  const ref = useRef<HTMLDivElement>(null);
  const followingRef = useRef(true);
  const restoringRef = useRef(false);
  const lastTopRef = useRef(0);
  const composerAttachedRef = useRef<{id: string | null; ready: boolean; hasComposer: boolean} | null>(null);

  useEffect(() => {
    const scroller = ref.current;
    if (!id || !ready || !scroller) return;
    const saved = positions.get(id);
    lastTopRef.current = scroller.scrollTop;
    followingRef.current = saved === undefined;
    restoringRef.current = saved !== undefined;
    let restore: ResizeObserver | undefined;
    const remember = () => {
      if (restoringRef.current || !scroller.clientHeight) return;
      const {scrollTop} = scroller;
      if (isNearBottom(scroller)) {
        positions.delete(id);
        followingRef.current = true;
      } else if (scrollTop < lastTopRef.current || positions.has(id)) {
        // Don't save intermediate positions while Astryx is following new content.
        positions.set(id, scrollTop);
        followingRef.current = false;
      }
      lastTopRef.current = scrollTop;
    };
    const jumpToLatest = (event: MouseEvent) => {
      if (!(event.target as Element).closest('.astryx-chat-layout-scroll-button button')) return;
      // A switch during Astryx's jump animation should still return to latest.
      restore?.disconnect();
      restore = undefined;
      restoringRef.current = false;
      positions.delete(id);
      followingRef.current = true;
      lastTopRef.current = scroller.scrollTop;
    };
    if (saved !== undefined) {
      // ChatLayout positions at latest on mount (rAF) and on the list's first
      // resize. Observe after the list so the restore follows both writes,
      // and Astryx sees the upward scroll and stops following on its own.
      restore = new ResizeObserver(() => {
        if (!scroller.clientHeight) return;
        restore?.disconnect();
        restore = undefined;
        restoringRef.current = false;
        lastTopRef.current = scroller.scrollTop;
        scroller.scrollTo({top: saved, behavior: 'instant'});
        remember();
      });
      restore.observe(scroller);
    }
    scroller.addEventListener('scroll', remember, {passive: true});
    scroller.addEventListener('click', jumpToLatest, true);
    return () => {
      restore?.disconnect();
      restoringRef.current = false;
      scroller.removeEventListener('scroll', remember);
      scroller.removeEventListener('click', jumpToLatest, true);
    };
  }, [id, ready, positions]);

  useEffect(() => {
    const previousAttachment = composerAttachedRef.current;
    composerAttachedRef.current = {id, ready, hasComposer};
    const scroller = ref.current;
    if (!id || !ready || !hasComposer || !scroller) return;
    const composer = scroller.querySelector('.composer-area');
    if (!composer) return;
    const reattached = previousAttachment?.id === id && previousAttachment.ready === true && !previousAttachment.hasComposer;
    if (reattached && !restoringRef.current && followingRef.current && scroller.clientHeight) {
      scroller.scrollTo({top: scroller.scrollHeight, behavior: 'instant'});
      lastTopRef.current = scroller.scrollTop;
      positions.delete(id);
    }
    let previousHeight: number | undefined;
    const observer = new ResizeObserver(entries => {
      if (!scroller.clientHeight || !composer.isConnected) return;
      const entry = entries[entries.length - 1];
      const height = entry?.borderBoxSize?.[0]?.blockSize ?? composer.getBoundingClientRect().height;
      const priorHeight = previousHeight;
      previousHeight = height;
      if (priorHeight === undefined || height <= priorHeight) return;
      if (restoringRef.current || !followingRef.current) return;
      scroller.scrollTo({top: scroller.scrollHeight, behavior: 'instant'});
      lastTopRef.current = scroller.scrollTop;
      positions.delete(id);
    });
    observer.observe(composer);
    return () => observer.disconnect();
  }, [id, ready, hasComposer, positions]);

  return ref;
}

type ChatProps = {
  options: Pick<ConversationOptions, 'title' | 'project' | 'harness' | 'newSession' | 'compactNav' | 'compactNew' | 'retry'> & QueuedControls;
  read: TranscriptRead;
  shown: boolean;
  detached: boolean;
  positions: Map<string, number>;
  needsInput: boolean;
  status?: string;
  canStart: boolean;
  isSummary: boolean;
  composer?: ReactNode;
  voiceTranscript: VoiceTranscriptStore;
  decisions?: ReactNode;
};

function Conversation({options, read, shown, detached, positions, needsInput, status, canStart, isSummary, composer, decisions, voiceTranscript}: ChatProps) {
  const {title, project, harness, newSession, compactNav, compactNew, retry, queued, withdrawQueued} = options;
  const {id, data, error: readFailed} = read;
  const getVoiceHistory = useCallback(() => voiceTranscript.getSnapshot(id), [id, voiceTranscript]);
  const voiceHistory = useSyncExternalStore(voiceTranscript.subscribe, getVoiceHistory);
  const working = data?.working ?? false;
  const emptyState = id ? (
    <VStack gap={2} hAlign="center" className="chat-empty">
      {data
        ? <Text color="secondary" role="status">{working ? 'Waiting for the first message…' : 'No messages yet'}</Text>
        : <Spinner label="Loading conversation…" />}
    </VStack>
  ) : (
    <VStack hAlign="center" className="chat-empty">
      <Heading level={2}>What should we work on?</Heading>
    </VStack>
  );
  const messages = data?.messages;
  const hasMessages = Boolean(messages && (messages.length || voiceHistory.length));
  const streamingVoice = voiceHistory.some(block => !block.ended && block.turns.some(turn => !turn.isFinal));
  const scroll = useTranscriptScroll(id, shown && (hasMessages || Boolean(decisions)), Boolean(composer), positions);
  const transcript = useRef<HTMLDivElement>(null);
  const find = useConversationFind(shown && Boolean(id && hasMessages), detached, transcript, scroll);
  useEffect(() => {
    const document = scroll.current?.ownerDocument;
    if (!shown || !document) return;
    const copy = (event: ClipboardEvent) => copyTranscriptMath(event, document);
    document.addEventListener('copy', copy);
    return () => document.removeEventListener('copy', copy);
  }, [detached, scroll, shown]);
  const messageRows = useMemo(() => {
    if (!id || !messages) return;
    const latestPreview = latestToolPreviewId(messages, working);
    return messages.map(message => {
      const item = message.role === 'queued' ? queued?.get(message.id) : undefined;
      return <Message key={`${id}:${message.id}`} sessionId={id} {...message}
        autoExpandPreview={message.id === latestPreview} working={working && Boolean(message.activity?.preview)}
        withdrawQueued={item ? withdrawQueued : undefined} withdrawing={item?.withdrawal !== undefined} />;
    });
  }, [id, messages, working, queued, withdrawQueued]);
  const transcriptRows = useMemo(() => {
    if (!messages || !voiceHistory.length) return messageRows;
    const anchors = voiceAnchors(messages, voiceHistory);
    const rows: ReactNode[] = [];
    const appendBlocks = (index: number) => {
      const blocks = anchors.get(index);
      if (blocks) for (const block of blocks) rows.push(<VoiceHistoryBlock key={block.token} block={block} />);
    };
    appendBlocks(-1);
    messageRows?.forEach((row, index) => {
      rows.push(row);
      appendBlocks(index);
    });
    return rows;
  }, [messages, messageRows, voiceHistory]);

  return (
    <Layout height="fill" role="main" padding={0} className="conversation" header={
      <LayoutHeader hasDivider padding={0} className="chat-header">
        <HStack gap={3} vAlign="center" className="chat-header-row">
          {compactNav}
          <StackItem size="fill" className="chat-details">
            <SessionContext id={id} title={<Heading level={1} className="chat-title" maxLines={1}>{title}</Heading>}
              project={project} harness={id ? harness : newSession.harness || null}
              context={data} newSession={newSession} canStart={canStart} isSummary={isSummary} />
          </StackItem>
          {status && (
            <Text type="supporting" color="secondary" role="status" className="chat-status"
              data-tone={['Error', 'Disconnected', 'Unavailable'].includes(status) ? 'error' : needsInput ? 'waiting' : undefined}>{status}</Text>
          )}
          {find.trigger}
          {compactNew}
        </HStack>
        {find.panel}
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
          {hasMessages || decisions || readFailed ? (
            <ChatMessageList ref={transcript} align="top" gap={4} aria-label="Transcript"
              isStreaming={streamingVoice || (working && !needsInput)}>
              {readFailed && <ReadError message={readFailed} retry={retry} />}
              {transcriptRows}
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
  const attach = useCallback((slot: HTMLElement | null) => {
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
  const {id, revision, sending, waiting, newSession, focusRequest, editor, answer, onSettled} = options;
  const read = useTranscript(id, revision, sending);
  // Per-workspace and in memory only; no transcript data is retained here.
  const [positions] = useState(() => new Map<string, number>());
  const {data, error: readFailed, revision: readRevision, startedAt} = read;
  const [voiceTranscript] = useState(createVoiceTranscriptStore);
  const voiceAfter = useMemo(() => {
    const messages = data?.messages;
    if (!messages) return;
    for (let index = messages.length - 1; index >= 0; index--) {
      if (messages[index].role !== 'queued') return messages[index].id;
    }
  }, [data?.messages]);
  const working = data?.working ?? false;
  const lastTurn = useRef<{id: string | null; working: boolean}>(null);
  useEffect(() => {
    if (!data) return;
    if (lastTurn.current?.id === id && lastTurn.current.working && !working) onSettled();
    lastTurn.current = {id, working};
  }, [id, data, working, onSettled]);

  const [modelReady, setModelReady] = useState(false);
  const decisions = data?.decisions;
  const needsInput = Boolean(decisions?.length || (working && data?.status === 'Waiting') || (!data && waiting));
  const starting = !id && newSession.starting;
  const cliReady = Boolean(newSession.harness && !newSession.starting && !newSession.loadFailed);
  const canStart = cliReady && (newSession.harness !== 'omp' || modelReady);
  const sendBlock = id
    ? options.reconnecting ? 'Wait for the session to reconnect before sending.'
      : data?.disconnect ? 'Reconnect this session before sending.'
      : readFailed ? 'The conversation is unavailable. Wait for it to reload and try again.'
      : !data || readRevision !== revision ? 'The conversation is still loading. Try again when it is ready.'
      : needsInput ? decisions?.length ? 'Answer the pending decision before sending.' : 'The session is waiting for your input.'
      : options.interrupting ? 'The session is interrupting. Try again once it stops.' : undefined
    : newSession.loadFailed ? 'Could not load harnesses. Retry loading them before sending.'
      : !newSession.harness ? newSession.harnesses ? 'No harness is available to start a session.' : 'Harnesses are still loading. Try again when they are ready.'
      : undefined;
  const canInterrupt = working && readRevision === revision && !readFailed && !options.interrupting;
  const canEscapeInterrupt = canInterrupt && !needsInput && !sending;
  const phase = options.interrupting ? 'interrupting' : starting ? 'starting'
    : readFailed || data?.disconnect ? undefined : needsInput ? 'waiting' : working ? 'working' : undefined;
  const status = readFailed ? 'Unavailable' : data?.disconnect ? 'Disconnected' : needsInput ? 'Needs you'
    : phase || sending ? undefined : data?.status.trim();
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
  }, [editor]);
  useLayoutEffect(() => {
    requestedFocus.current = focusRequest;
    requestEditorFocus();
  }, [focusRequest, requestEditorFocus]);

  const composer = usePaneSlot(requestEditorFocus);
  const voice = usePaneSlot();
  const voiceTrigger = usePaneSlot();
  const decision = usePaneSlot();
  const decisionSlot = decisions?.length ? <section className="decision-slot" ref={decision.attach} /> : null;
  const portals = (
    <>
      {createPortal(<Composer options={options} todos={data?.todos} commands={readFailed ? undefined : data?.commands}
        voice={<VStack ref={voice.attach} gap={0} className="live-voice-slot" />}
        voiceTrigger={<HStack ref={voiceTrigger.attach} gap={0} className="session-control-voice-slot" />}
        working={working} activeTurn={data?.activeTurn} cliReady={cliReady} canStart={canStart} onModelReady={setModelReady}
        sendBlock={sendBlock} sending={sending} feedback={options.sendFeedback}
        canInterrupt={canInterrupt} canEscapeInterrupt={canEscapeInterrupt} editor={editor}
        status={<ComposerStatus phase={phase} startedAt={phase === 'working' ? startedAt : undefined}
          canInterrupt={canEscapeInterrupt} transcript={readFailed ? undefined : data} />}
        recovery={data?.disconnect && <HStack gap={2} vAlign="center">
            <Text role="alert" type="supporting" className="action-error">
              Session disconnected: {data.disconnect} Check the transcript before resending.
            </Text>
            <Button label={options.reconnecting ? 'Reconnecting…' : 'Reconnect'} variant="secondary" size="sm"
              isDisabled={options.reconnecting || sending} onClick={options.reconnect} />
          </HStack>} />, composer.host)}
      {decisions?.length ? createPortal(<DecisionCards decisions={decisions} onAnswer={answer} />, decision.host, id) : null}
    </>
  );

  function renderTile(tile: Exclude<Tile, 'sidebar'>, visible: ReadonlySet<Tile>, detached: boolean) {
    const composerSlot = <>
      <section ref={composer.attach} />
      {!detached && createPortal(<LiveVoice session={id} idleHost={voiceTrigger.host} after={voiceAfter}
        transcriptReady={data !== undefined} onTranscript={voiceTranscript.update} />, voice.host)}
    </>;
    // A visited tile can be parked in an offscreen grid mount. It should
    // never take the shared controls away from their visible destination.
    const shown = visible.has(tile);
    switch (tile) {
      case 'chat':
        return <Conversation key={id} options={options} read={read} shown={shown} detached={detached} positions={positions}
          needsInput={needsInput} status={status} canStart={canStart} isSummary={visible.has('composer')}
          voiceTranscript={voiceTranscript}
          composer={shown && !visible.has('composer') ? composerSlot : undefined}
          decisions={shown && !visible.has('decisions') ? decisionSlot : undefined} />;
      case 'composer':
        return (
          <section className="standalone-composer" aria-label="Session composer">
            <Text type="supporting" color="secondary" maxLines={1} className="pane-session-title">{options.title}</Text>
            {shown && (
              <>
                {readFailed && !visible.has('chat') && !visible.has('decisions') && <ReadError message={readFailed} retry={options.retry} />}
                <VStack gap={0} className="standalone-composer-context">
                  <SessionContext id={id} project={options.project} harness={id ? options.harness : newSession.harness || null}
                    context={data} newSession={newSession} canStart={canStart} />
                </VStack>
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
                  {readFailed && !visible.has('chat') && <ReadError message={readFailed} retry={options.retry} />}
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
