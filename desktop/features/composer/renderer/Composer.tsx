import {useSlots, type RendererSlots} from '../../../app/shared/slots';
import {memo, useCallback, useEffect, useId, useMemo, useRef, useState, useSyncExternalStore, type KeyboardEvent, type ComponentProps} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {ChatComposer} from '@astryxdesign/core/Chat';
import {useMediaQuery} from '@astryxdesign/core/hooks';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {Token} from '@astryxdesign/core/Token';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';
import type {Transcript} from '../../../app/shared/api';
import type {BusySendMode} from '../../preferences/shared/api';
import {describePromptFileType, formatFileSize} from '../shared/promptFiles';
import type {ComposerControlAccess} from '../../session-controls/renderer/api';
import {ComposerIcon} from '../../../ui/ComposerIcons';
import {useComposer, useConversationStatus} from './composerContext';
import {AttachFiles} from './AttachImages';
import {
  commandSuggestions, completionInsertion, draftModelCommand, draftModelCommands, draftModelSelection,
  modelArgumentSuggestions, modelRoleCommand, sameCompletion, slashCompletion, type CompletionToken,
} from './composerCompletion';
import {ComposerGlow} from './ComposerGlow';
import {mentionCompletion, mentionTrigger, projectMention, useProjectSuggestions} from './composerMentions';
import {ComposerStatus, Elapsed, WorkingIndicator} from './ComposerStatus';
import {useComposerSuggestions, type ComposerSuggestion} from './ComposerSuggestions';
import {ComposerTextarea} from './ComposerTextarea';
import {type DraftScope, harnessIsReady} from './draftLaunch';
import {AttachedImagePreview, PastedImage} from './PastedImage';
import {changeDraftText, hasDraftContent, type Draft, activeImages, addFiles, isPngFile, pasteImages, removeFile, removeImage, unavailableOmpSessionCommand} from './promptDraft';
import {usePaneSlot} from '../../../ui/usePaneSlot';
import {FileChipIcon} from '../../../ui/FileChipIcon';
import {harnessNames} from '../../../ui/harnessNames';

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

type ComposerProps = ComponentProps<RendererSlots['Composer']>;

export function Composer({read, voice, voiceTrigger, voiceLabel, outputRate, signal, editor, rotateWords}: ComposerProps) {
  const {MobileChanges, SessionControls} = useSlots();
  const options = useComposer();
  const {id, project, harness, drafts, updateDraft, newSession, operations, operation} = options;
  const {data, error: readFailed, revalidating} = read;
  const {needsDecision, needsInput} = useConversationStatus(read);
  const {readiness, onModelReady} = newSession;
  const canStart = readiness.ready;
  const working = data?.working ?? false;
  const sending = operation?.send ?? false;
  const reconnecting = operation?.reconnect ?? false;
  const feedback = operation?.deliveryFailure ?? operation?.sendFeedback;
  const sendBlock = id
    ? reconnecting ? 'Wait for the session to reconnect before sending.'
      : data?.disconnect ? 'Reconnect this session before sending.'
      : readFailed ? 'The conversation is unavailable. Wait for it to reload and try again.'
      : !data || revalidating ? 'The conversation is still loading. Try again when it is ready.'
      : needsInput ? needsDecision ? 'Answer the pending decision before sending.' : 'The session is waiting for your input.'
      : operation?.interrupt ? 'The session is interrupting. Try again once it stops.' : undefined
    : readiness.block;
  const canInterrupt = working && !revalidating && !readFailed && !operation?.interrupt;
  const canEscapeInterrupt = canInterrupt && !needsInput && !sending;
  const phase = operation?.interrupt ? 'interrupting' : !id && newSession.starting ? 'starting'
    : readFailed || data?.disconnect ? undefined : needsInput ? 'waiting' : working ? 'working' : undefined;
  const startedAt = phase === 'working' ? read.startedAt : undefined;
  const transcript = readFailed ? undefined : data;
  const commands = transcript?.commands;
  const {todos, branch, stream, activeTurn} = data ?? {};
  const sendBlocked = (reason?: string) => operations.blocked(id, reason);
  const send = (mode?: BusySendMode, turn?: string) => { if (id) void operations.send(id, drafts.getSnapshot(id).draft, mode, turn); };
  const reconnect = useCallback(async () => Boolean(id && await operations.control(id, 'reconnect') === true), [id, operations]);
  const interrupt = useCallback(() => { if (id) void operations.control(id, 'interrupt'); }, [id, operations]);
  const recovery = data?.disconnect && <HStack gap={2} vAlign="center">
    <Text role="alert" type="supporting" className="action-error">
      Session disconnected: {data.disconnect} Check the transcript before resending.
    </Text>
    <Button label={reconnecting ? 'Reconnecting…' : 'Reconnect'} variant="secondary" size="sm"
      isDisabled={reconnecting || sending} onClick={reconnect} />
  </HStack>;
  const simpleWorking = !rotateWords && phase === 'working' && !transcript?.composerActivity && startedAt !== undefined;
  const status = simpleWorking
    ? <HStack gap={0} className="composer-status" data-phase="working">
        <VisuallyHidden role="status">Working…</VisuallyHidden>
        <Elapsed key={startedAt} startedAt={startedAt} />
      </HStack>
    : <ComposerStatus phase={phase} rotateWords={rotateWords} canInterrupt={canEscapeInterrupt} transcript={transcript} />;
  const isNonlocal = Boolean(id?.startsWith('peer:'));
  const draftSession = useRef(id);
  draftSession.current = id;
  const subscribe = useCallback((notify: () => void) => drafts.subscribe(id, notify), [drafts, id]);
  const getSnapshot = useCallback(() => drafts.getSnapshot(id), [drafts, id]);
  const {draft, error} = useSyncExternalStore(subscribe, getSnapshot);
  type ActiveCompletion = CompletionToken & {kind: 'commands' | 'files'};
  const [completion, setCompletion] = useState<{session: string | null; token: ActiveCompletion} | null>(null);
  const composingCompletion = useRef(false);
  const canMention = !!id && !!project && !isNonlocal;
  const active = completion?.session === id && !isNonlocal ? completion.token : null;
  const effectiveHarness = id ? harness : newSession.harness;
  const ompSession = effectiveHarness === 'omp';
  const draftHarnessReady = !id && Boolean(newSession.harnesses?.some(row => row.id === newSession.harness && harnessIsReady(row)));
  const [controlAccess, setControlAccess] = useState<ComposerControlAccess>();
  const [draftBlock, setDraftBlock] = useState<{scope: DraftScope; message: string} | null>(null);
  useEffect(() => { setDraftBlock(null); }, [canStart, newSession.scope]);
  const chatSettings = usePaneSlot();
  const controlFeedback = usePaneSlot();
  const {onControlAccess} = options;
  const publishControls = useCallback((access: ComposerControlAccess | undefined) => {
    setControlAccess(access);
    onControlAccess?.(access);
  }, [onControlAccess]);
  const applicableControls = controlAccess?.session === id && controlAccess.state.harness === effectiveHarness &&
    (id || controlAccess.project === (project ?? null)) ? controlAccess : undefined;
  const localRole = Boolean(applicableControls?.state.bound &&
    !commands?.some(command => command.name === 'role' || command.aliases?.includes('role')));
  const availableCommands = useMemo(() => !ompSession ? (id ? commands : undefined)
    : !id ? draftModelCommands
    : localRole ? [...(commands ?? []), modelRoleCommand] : commands, [ompSession, id, localRole, commands]);
  const mentionQuery = active?.kind === 'files' && canMention ? active.query : undefined;
  const commandRows = useMemo(() => {
    if (active?.kind !== 'commands' || !availableCommands) return [];
    if (!active.argument) return commandSuggestions(availableCommands, active.query, ompSession);
    if (!ompSession) return [];
    if (!applicableControls) return [];
    return modelArgumentSuggestions(active, {
      models: applicableControls.state.models, roles: applicableControls.state.roles, efforts: applicableControls.efforts,
    });
  }, [active, availableCommands, applicableControls, ompSession]);
  const fileSuggestions = useProjectSuggestions(id, project, mentionQuery);
  function completionAt(input: HTMLTextAreaElement): ActiveCompletion | null {
    if (isNonlocal || composingCompletion.current || input.ownerDocument.activeElement !== input) return null;
    const {value, selectionStart: start, selectionEnd: end} = input;
    const slash = availableCommands && slashCompletion(value, start, end, availableCommands);
    if (slash) return {...slash, kind: 'commands'};
    const mention = canMention ? mentionCompletion(value, start, end) : null;
    return mention && {...mention, kind: 'files'};
  }
  function readCompletion(input: HTMLTextAreaElement) {
    const token = completionAt(input);
    setCompletion(current => token
      ? current?.session === id && current.token.kind === token.kind && sameCompletion(current.token, token) ? current : {session: id, token}
      : null);
  }
  function setEditorValue(input: HTMLTextAreaElement, text: string, caret: number) {
    input.value = text;
    input.setSelectionRange(caret, caret);
  }
  function replaceDraftText(input: HTMLTextAreaElement, start: number, end: number, value: string) {
    input.setSelectionRange(start, end);
    if (!input.ownerDocument.execCommand('insertText', false, value)) {
      setEditorValue(input, input.value.slice(0, start) + value + input.value.slice(end), start + value.length);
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
    if (token.kind === 'commands' && !token.argument) readCompletion(input);
    else setCompletion(null);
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
  const emptyModelArgument = active?.kind === 'commands' && (active.argument === 'model' || active.argument === 'switch') && !active.query;
  const argumentStatus = emptyModelArgument && !commandRows.length
    ? applicableControls?.state.modelUnavailable ?? 'No model choices are available yet. Use the Model picker or try again.'
    : undefined;
  const suggestions = useComposerSuggestions({rows: mentioning ? fileSuggestions.rows : commandRows,
    popup: mentioning ? 'files' : commandRows.length || argumentStatus ? 'commands' : null,
    status: mentioning ? fileSuggestions.status : argumentStatus, accept: acceptCompletion, dismiss: () => setCompletion(null)});
  const acknowledgement = sending ? 'Sending message…' : !feedback?.failed ? feedback?.message : undefined;
  const shortcuts = useId();
  const promptHarness = harness && (id ? harness : harnessNames[harness] ?? harness);
  const hasSubmittableDraft = hasDraftContent(draft) && !sending && (id !== null || !newSession.starting);
  const localModelCommand = effectiveHarness === 'omp' && !id && !isNonlocal && Boolean(applicableControls) &&
    draftModelCommand(draft.text) !== undefined;
  const canSubmit = hasSubmittableDraft && (id !== null || canStart || localModelCommand);
  const images = useMemo(() => activeImages(draft), [draft]);
  const attachedFiles = draft.files;

  const mode = options.busyMessageMode;
  const alternate = mode === 'queue' ? 'steer' : 'queue';
  const touchEditor = useMediaQuery('(pointer: coarse)') && options.mobile;
  const busyHelp = `${touchEditor ? 'Tap' : 'Enter to'} ${mode}; Ctrl+Enter to ${alternate}. Steer adds to this turn when supported; Queue sends after it ends.`;
  const sendLabel = !working ? 'Send' : mode === 'queue' ? 'Queue' : 'Steer';
  const placeholder = voiceLabel ?? (working ? `${sendLabel} a message…` : promptHarness ? `Ask ${promptHarness} anything…` : 'Ask anything…');
  const stop = working && (
    <Button label="Interrupt" tooltip={canEscapeInterrupt ? 'Interrupt (Esc)' : 'Interrupt'} variant="secondary" size="sm"
      className="composer-stop" isIconOnly isDisabled={!canInterrupt} icon={<ComposerIcon name="stop" />} onClick={() => {
        editor.current?.focus({preventScroll: true});
        interrupt();
      }} />
  );
  function sendDraft(override = false) {
    if (!hasSubmittableDraft) return;
    editor.current?.focus({preventScroll: true});
    const command = harness === 'omp' && !isNonlocal && unavailableOmpSessionCommand(getSnapshot().draft.text);
    if (command) {
      sendBlocked(`${command} is not available in the desktop composer.`);
      return;
    }
    const snapshot = getSnapshot().draft;
    const modelCommand = effectiveHarness === 'omp' && draftModelCommand(snapshot.text);
    if (modelCommand && (!id || (modelCommand === 'role' && localRole))) {
      const pick = applicableControls && draftModelSelection(snapshot.text, {
        models: applicableControls.state.models, roles: applicableControls.state.roles, efforts: applicableControls.efforts,
      });
      if (!applicableControls || !pick || images.length || attachedFiles.length) {
        sendBlocked('Choose a listed model, model role or effort, and run this command without attachments.');
      } else {
        void applicableControls.select(pick.kind, pick.value, pick.modelEffort).then(applied => {
          if (!applied) {
            sendBlocked('The model selection is not available yet.');
          } else if (draftSession.current === id && getSnapshot().draft === snapshot) {
            sendBlocked();
            updateDraft(id, changeDraftText(snapshot, ''));
            setCompletion(null);
          }
        });
      }
      return;
    }
    const blocked = sendBlock ?? (!id && !canStart ? 'Choose a model for the new session first.' : undefined);
    if (blocked) {
      if (!id) setDraftBlock({scope: newSession.scope, message: `Message not sent. ${blocked} Your draft is unchanged.`});
      else sendBlocked(blocked);
      return;
    }
    if (!id) {
      newSession.start(true);
      return;
    }
    const delivery = working ? (override ? alternate : mode) : undefined;
    if (delivery === 'steer' && !activeTurn) {
      sendBlocked('Steer is unavailable for this turn. Use Queue to send after it ends.');
      return;
    }
    send(delivery, delivery === 'steer' ? activeTurn : undefined);
  }

  function onEditorKey(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (suggestions.onKeyDown(event)) return;
    if (event.defaultPrevented || event.metaKey || event.altKey || event.shiftKey
      || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (event.key === 'Tab' && !event.ctrlKey) {
      const token = completionAt(event.currentTarget);
      if (token?.kind === 'commands' && !token.query && (token.argument === 'model' || token.argument === 'switch')) {
        event.preventDefault();
        readCompletion(event.currentTarget);
        return;
      }
    }
    if (event.key === 'Escape' && !event.ctrlKey && canEscapeInterrupt) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) interrupt();
      return;
    }
    if (event.key !== 'Enter' || (touchEditor && !event.ctrlKey)) return;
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
      setEditorValue(input, fileResult.draft.text, start + imageResult.inserted.length);
    }
    updateDraft(id, fileResult.draft);
    return undefined;
  }

  return (
    <VStack gap={2} className="composer-area">
      {id && <SessionTodos key={id} todos={todos} />}
      {error && <Text role="alert" type="supporting" className="action-error">{error}</Text>}
      {recovery}
      {voice}
      {!sending && feedback?.failed && <Text role="alert" type="supporting" className="action-error">{feedback.message}</Text>}
      {!sending && draftBlock?.scope === newSession.scope && draftBlock.message === `Message not sent. ${sendBlock} Your draft is unchanged.`
        && <Text role="alert" type="supporting" className="action-error">{draftBlock.message}</Text>}
      <HStack gap={1} vAlign="center" wrap="wrap" role="group" aria-label="Chat controls" className="composer-toolbar">
        {startedAt !== undefined && <WorkingIndicator outputRate={outputRate} stream={simpleWorking || transcript?.composerActivity?.kind === 'thinking' ? stream : undefined} />}
        <HStack ref={chatSettings.attach} gap={0} className="session-settings-slot" />
        <HStack gap={1} vAlign="center" className="composer-tools">
          {voiceLabel && stop}
          {!options.mobile && <Button label="Rules" tooltip="Inspect instruction sources and rule settings" size="sm" variant="ghost" onClick={options.openRules} />}
          {options.mobile && id && project && !isNonlocal
            ? <MobileChanges key={id} session={id} project={project} branch={branch} />
            : options.commandSearch}
        </HStack>
      </HStack>
      <ChatComposer
        onSubmit={() => sendDraft()}
        value={draft.text}
        density="compact"
        elevation="none"
        className="conversation-composer"
        input={
          <VStack gap={2}>
            <ComposerGlow state={phase === 'working' || phase === 'waiting' ? phase : undefined} voice={signal} />
            {!simpleWorking && status}
            <VisuallyHidden role="status">{acknowledgement}</VisuallyHidden>
            {acknowledgement && <Text type="supporting" aria-hidden="true">{acknowledgement}</Text>}
            {images.length > 0 && <HStack gap={2} wrap="wrap" className="composer-images" role="group" aria-label="Pasted images">
              {images.map(({file, number}) => <PastedImage key={number} file={file} number={number} remove={() => remove(number)} />)}
            </HStack>}
            {attachedFiles.length > 0 && <VStack gap={1} className="composer-files">
              <HStack gap={2} wrap="wrap" role="group" aria-label="Attached files">
                {attachedFiles.map(({id: fileId, file}) => (
                  <AttachedImagePreview key={fileId} file={file}>
                    <Token
                      size="sm"
                      label={file.name}
                      icon={<Icon icon={FileChipIcon} size="sm" />}
                      endContent={<Text type="supporting" color="secondary">{describePromptFileType(file.name)} · {formatFileSize(file.size)}</Text>}
                      onRemove={() => removeAttachedFile(fileId)}
                    />
                  </AttachedImagePreview>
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
                placeholder={placeholder}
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
                  if (!files.length) return;
                  event.preventDefault();
                  void attachFiles(files);
                }}
                onKeyDown={onEditorKey}
              />
            </div>
            <VStack ref={controlFeedback.attach} gap={0} className="session-feedback-slot" />
          </VStack>
        }
        footerActions={(
          <>
            <AttachFiles isNonlocal={isNonlocal} insert={attachFiles} mention={canMention ? startMention : undefined} />
            <SessionControls
              session={id} harness={id ? harness ?? null : draftHarnessReady ? newSession.harness || null : null}
              project={project ?? null} onControlAccess={publishControls}
              workspaceRevision={id ? undefined : newSession.scope.workspaceRevision}
              resume={id ? reconnect : undefined} resuming={reconnecting} sending={sending}
              onModelReady={onModelReady}
              settingsHost={chatSettings.host} feedbackHost={controlFeedback.host} />
            {options.composerControls}
            <VisuallyHidden id={shortcuts}>{touchEditor ? 'Enter' : 'Shift+Enter'} for a new line. While working, {busyHelp}</VisuallyHidden>
          </>
        )}
        sendButton={<HStack gap={3} vAlign="center" wrap="wrap" className="composer-send-actions">
          {voiceTrigger}
          {!voiceLabel && <>
            {simpleWorking && status}
            {!simpleWorking && startedAt !== undefined && <Elapsed key={startedAt} startedAt={startedAt} />}
            {stop}
          </>}
          {((!working && !voiceLabel) || hasDraftContent(draft)) &&
            <Button label={sendLabel} tooltip={working ? busyHelp : 'Send'} variant="primary" type="button"
              data-omgui-recipe="button.accent" size="sm" isIconOnly={!working}
              isDisabled={!canSubmit} icon={<Icon icon="arrowUp" size="sm" />} onClick={() => sendDraft()} />}
        </HStack>}
      />
    </VStack>
  );
}

