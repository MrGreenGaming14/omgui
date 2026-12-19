import type {MobileActions} from '../../navigation/renderer/api';
import {useSlots} from './slots';
import {errorMessage} from '../../../app/shared/errorMessage';
import {createContext, memo, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent as ReactMouseEvent, type ReactNode, type RefObject} from 'react';
import {createPortal} from 'react-dom';
import {Button} from '@astryxdesign/core/Button';
import {ChatLayout, ChatMessage, ChatMessageBubble, ChatMessageList, ChatSystemMessage} from '@astryxdesign/core/Chat';
import {useClipboard} from '@astryxdesign/core/hooks';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, Layout, LayoutContent, LayoutHeader, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Tab, TabList} from '@astryxdesign/core/TabList';
import {Heading, Text} from '@astryxdesign/core/Text';
import {Token} from '@astryxdesign/core/Token';
import type {Transcript} from '../../transcript/shared/api';
import type {ProjectWorkspace} from '../../projects/shared/api';
import type {TranscriptRead} from '../../transcript/shared/api';
import {formatFileSize, type VoiceSignal} from '../../composer/shared/api';
import type {VoiceTurn} from '../../voice/shared/api';
import {activityHistory, activityPageStart, isLatestNotice, latestToolIndex} from '../../transcript/shared/api';
import type {Tile} from '../../tiling/shared/api';
import type {VoiceBlock} from '../../voice/renderer/api';
import {usePaneSlot} from '../../../ui/usePaneSlot';
import {FileChipIcon} from '../../../ui/FileChipIcon';
import {harnessNames} from '../../../ui/harnessNames';
import './composerKeywords.css';
import './composerSuggestions.css';
import {FolderIcon} from '../../../ui/SidebarIcons';
import {useConversationFind} from './ConversationFind';
import type {DelegatedChild} from '../../session-activity/renderer/api';
import type {SurfaceReferenceItem} from '../../surfaces/renderer/api';
import {useToast} from '@astryxdesign/core/Toast';
import {bindTileZoom} from '../../../ui/tileZoom';
import type {ThoughtStreamPolicy} from '../../theme/renderer/api';

const emptyGalleries: ReadonlyMap<string, readonly SurfaceReferenceItem[]> = new Map();

function CopyMessageButton({text}: {text: string}) {
  const {copy, isCopied} = useClipboard({announce: 'Message copied'});
  return <Button label="Copy message" size="sm" variant="ghost"
    icon={<Icon icon={isCopied ? 'check' : 'copy'} size="sm" />}
    onClick={() => void copy(text)} />;
}

type SourceMessageProps = Transcript['messages'][number] & {
  thoughtStream: ThoughtStreamPolicy;
  sessionId: string; autoExpandPreview: boolean; working: boolean; streaming?: boolean; surfaces?: readonly SurfaceReferenceItem[];
};

function ChatSource({anchor, children}: {anchor: string; children: ReactNode}) {
  return <VStack as="section" gap={0} tabIndex={-1} aria-label="Session Activity source"
    data-activity-chat-anchor={anchor} className="transcript-activity-source">{children}</VStack>;
}

const Message = memo(function Message({id, sessionId, role, text, images, files, activity, thoughtStream, autoExpandPreview, working, streaming, surfaces}: SourceMessageProps) {
  const {MessageContent, ChatImage, PreviewScope, SurfaceGallery, imageColor, imageTokens} = useSlots();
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
          {images && images.length > 0 && <HStack gap={2} wrap="wrap" vAlign="center" className="sent-images">
            {images.map(({key, label}, index) => {
              if (!key) return <Text key={index}>{label} unavailable</Text>;
              const number = numberByIndex?.[index];
              const name = number === undefined ? label : `Image #${number}`;
              const inspector = <ChatImage key={key} name={name} session={sessionId} imageKey={key} />;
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
      <PreviewScope.Provider value={id}>
        <MessageContent sessionId={sessionId} role={role} text={text} streaming={streaming} />
        {surfaces && sessionId && <SurfaceGallery session={sessionId} references={surfaces} />}
      </PreviewScope.Provider>
    </ChatMessage>;
  }
  const shown = thoughtStream.show(role, activity);
  if (shown === null) return null;
  const full = thoughtStream.expandAll && !!shown;
  return <MessageContent key={shown && thoughtStream.key} sessionId={sessionId} role={role} text={text} activity={shown}
    autoExpandPreview={shown && !thoughtStream.expandLatest ? full : autoExpandPreview} fullActivity={full} working={working} />;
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

function ActivityHistory({messages, start, end, label, sessionId, thoughtStream, working, target}: {
  messages: Transcript['messages']; start: number; end: number; label: string; sessionId: string; working: boolean;
  thoughtStream: ThoughtStreamPolicy;
  target?: ActivityChatJump;
}) {
  const [open, setOpen] = useState(false);
  useLayoutEffect(() => { if (target) setOpen(true); }, [target]);
  const rows = [];
  if (open) for (let i = start; i < end; i++) {
    const message = messages[i];
    const row = <Message key={message.id} sessionId={sessionId} {...message} thoughtStream={thoughtStream} autoExpandPreview={false}
      working={working && message.role === 'tool'} />;
    rows.push(target?.anchor === message.id ? <ChatSource key={message.id} anchor={message.id}>{row}</ChatSource> : row);
  }
  return <VStack gap={1} className="transcript-activity">
    <Button label={label} variant="ghost" size="sm" className="transcript-activity-trigger"
      icon={<Icon icon={open ? 'chevronDown' : 'chevronRight'} size="xsm" color="secondary" />}
      aria-expanded={open} onClick={() => setOpen(!open)} />
    {open && <VStack gap={4} paddingInlineStart={2}>{rows}</VStack>}
  </VStack>;
}

export interface ActivityChatJump {
  sessionId: string;
  anchor: string;
}

interface ConversationOptions {
  id: string | null;
  project?: string | null;
  harness?: string | null;
  workspace?: ProjectWorkspace | null;
  mobileActions?: MobileActions;
  openProjects: () => void;
  activityChatJump?: ActivityChatJump;
  title: string;
  openChildSession: (id: string) => void;
  focusRequest: number;
  editor: RefObject<HTMLTextAreaElement | null>;
  compactNav?: ReactNode;
  compactNew?: ReactNode;
  topbarControls?: ReactNode;
  answer: (decisionId: string, values: string[], reason: string) => Promise<void>;
}

type SessionContextProps = {
  id: string | null;
  title?: ReactNode;
  project?: string | null;
  harness?: string | null;
  context?: Pick<Transcript, 'cwd' | 'branch' | 'mode'>;
  workspace?: ProjectWorkspace | null;
  isSummary?: boolean;
};

function SessionContext({id, title, project, harness, context, workspace, isSummary = false}: SessionContextProps) {
  const {NewSessionControls} = useSlots();
  const projectName = project?.trim() || (id?.startsWith('peer:') ? 'Remote workspace' : id ? 'Local workspace' : 'No project selected');
  const harnessLabel = harness ? (harnessNames[harness] ?? harness) : undefined;
  const modeLabel = context?.mode && context.mode !== 'normal'
    ? (context.mode === 'plan' ? 'Plan mode' : context.mode)
    : undefined;
  const showNewControls = !id && !isSummary;
  const cwd = id ? context?.cwd : showNewControls ? workspace?.folder : undefined;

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
              <NewSessionControls />
            ) : (
              harnessLabel && <Token size="sm" label={harnessLabel} className="session-context-harness" />
            )}
            {modeLabel && <Token size="sm" color={context?.mode === 'plan' ? 'yellow' : 'default'} label={modeLabel} className="session-context-mode" />}
          </HStack>
        )}
      </HStack>
      {cwd && (
        <HStack gap={2} vAlign="center" className="session-context-directory">
          <Icon icon={FolderIcon} size="sm" color="secondary" />
          <Text type="supporting" color="secondary" maxLines={id ? 1 : undefined} wordBreak="break-word"
            className="session-context-folder">{cwd}</Text>
          {context?.branch && <Token size="sm" label={context.branch} className="session-context-branch" />}
        </HStack>
      )}
      {showNewControls && (
        <Text type="supporting" color="secondary">
          {!project ? 'Choose a working folder when you start or send your first message. A project saves its folder for future chats.'
            : workspace === undefined ? 'Checking the project’s working folder…'
            : workspace === null ? 'Could not read the project’s working folder.'
            : !workspace.available ? 'The project’s folder is unavailable. Start or send to review repair options.'
            : 'New chats in this project start in this folder.'}
        </Text>
      )}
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

const followThreshold = 10;

function isNearBottom(scroller: HTMLElement) {
  return scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop <= followThreshold;
}

const messagePageSize = 32;
type ReadingPosition = {first: number; top: number};
type PrependMode = 'page' | 'fill' | 'all' | 'home';
type PrependAnchor = 'top' | 'bottom' | {bottomOffset: number; row: Element | null; top: number};
type RestoreInput = {mode: Exclude<PrependMode, 'fill'>} | {pixels: number};

function isNearHistoryEdge(scroller: HTMLElement) {
  return scroller.scrollTop <= scroller.clientHeight / 2;
}

function visibleRow(scroller: HTMLElement, button: HTMLButtonElement | null) {
  const first = button?.nextElementSibling ?? null;
  if (!first || !button?.parentElement) return null;
  const viewportTop = scroller.getBoundingClientRect().top + scroller.clientTop;
  if (first.getBoundingClientRect().bottom > viewportTop) return first;
  const rows = button.parentElement.children;
  let lo = 0;
  let hi = rows.length - 1;
  while (lo < hi) {
    const middle = (lo + hi) >>> 1;
    if (rows[middle].getBoundingClientRect().bottom > viewportTop) hi = middle;
    else lo = middle + 1;
  }
  return rows[lo];
}

function afterScrollFrame(scroller: HTMLElement, run: () => void, afterGrowth = false) {
  const view = scroller.ownerDocument.defaultView!;
  const observer = new view.ResizeObserver(() => {
    if (!scroller.clientHeight) return;
    observer.disconnect();
    run();
  });
  let frame = view.requestAnimationFrame(() => {
    if (afterGrowth) frame = view.requestAnimationFrame(() => observer.observe(scroller));
    else observer.observe(scroller);
  });
  return () => {
    view.cancelAnimationFrame(frame);
    observer.disconnect();
  };
}

function useTranscriptScroll(id: string | null, ready: boolean, hasComposer: boolean,
  positions: Map<string, ReadingPosition>, messages: Transcript['messages'] | undefined,
  jump?: ActivityChatJump, jumpIndex = -1) {
  const ref = useRef<HTMLDivElement>(null);
  const transcript = useRef<HTMLDivElement>(null);
  const followingRef = useRef(true);
  const restoringRef = useRef(false);
  const lastTopRef = useRef(0);
  const viewportHeight = useRef(0);
  const composerAttachedRef = useRef<{id: string | null; ready: boolean; hasComposer: boolean} | null>(null);
  const [start, setStart] = useState(() => id ? positions.get(id)?.first : undefined);
  const count = messages?.length ?? 0;
  const first = messages ? activityPageStart(messages, Math.min(start ?? Infinity, Math.max(0, count - messagePageSize))) : 0;
  if (count && start !== first) setStart(first);
  const firstRef = useRef(first);
  const earlier = useRef<HTMLButtonElement>(null);
  const anchorRef = useRef<PrependAnchor | undefined>(undefined);
  const afterRestore = useRef<RestoreInput | undefined>(undefined);

  const prepend = useCallback((mode: PrependMode) => {
    const scroller = ref.current;
    if (!scroller?.clientHeight) return;
    if (restoringRef.current) {
      if (mode !== 'fill' && (mode !== 'page' || !afterRestore.current || 'pixels' in afterRestore.current)) {
        afterRestore.current = {mode};
      }
      return;
    }
    const onePage = mode === 'page' || mode === 'fill';
    if (!firstRef.current || (onePage && anchorRef.current !== undefined)) return;
    if (mode === 'home') {
      anchorRef.current = 'top';
    } else if (mode === 'fill') {
      anchorRef.current = 'bottom';
    } else {
      const row = visibleRow(scroller, earlier.current);
      anchorRef.current = {bottomOffset: scroller.scrollHeight - scroller.scrollTop, row, top: row?.getBoundingClientRect().top ?? 0};
    }
    setStart(onePage ? Math.max(0, firstRef.current - messagePageSize) : 0);
  }, []);
  const fillHistory = useCallback(() => {
    if (!firstRef.current) return;
    const scroller = ref.current;
    if (scroller?.clientHeight && followingRef.current && !restoringRef.current &&
        scroller.scrollHeight - scroller.clientHeight <= followThreshold &&
        scroller.ownerDocument.activeElement !== earlier.current) prepend('fill');
  }, [prepend]);
  const queueUp = useCallback((pixels: number) => {
    const requested = afterRestore.current;
    if (!requested) afterRestore.current = {pixels};
    else if ('pixels' in requested) requested.pixels += pixels;
  }, []);
  const upwardInput = useCallback((pixels: number) => {
    const scroller = ref.current;
    if (!scroller?.clientHeight) return false;
    if (restoringRef.current) {
      queueUp(pixels);
      return true;
    }
    if (!firstRef.current || scroller.scrollTop >= 1) return false;
    prepend('page');
    return true;
  }, [prepend, queueUp]);
  const revealHistory = useCallback(() => prepend('all'), [prepend]);
  const showEarlier = useCallback(() => {
    transcript.current?.focus({preventScroll: true});
    prepend('page');
  }, [prepend]);
  const onTranscriptClick = useCallback((event: ReactMouseEvent<HTMLElement>) => {
    const doc = event.currentTarget.ownerDocument;
    if ((doc.activeElement === doc.body || doc.activeElement === event.currentTarget.closest('.conversation')) &&
        doc.getSelection()?.isCollapsed &&
        !(event.target as Element).closest('.composer-area, button, a, input, textarea, dialog')) {
      transcript.current?.focus({preventScroll: true});
    }
  }, []);
  const onTranscriptKeyDown = useCallback((event: KeyboardEvent<HTMLDivElement>) => {
    if ((!firstRef.current && !restoringRef.current) || event.defaultPrevented || event.shiftKey || event.altKey || event.metaKey ||
        (event.target !== event.currentTarget && event.target !== earlier.current)) return;
    if (event.key === 'Home') {
      event.preventDefault();
      event.currentTarget.focus({preventScroll: true});
      prepend('home');
    } else if (!event.ctrlKey && (event.key === 'PageUp' || event.key === 'ArrowUp')) {
      if (event.target === earlier.current) event.currentTarget.focus({preventScroll: true});
      const pixels = event.key === 'PageUp' ? (ref.current?.clientHeight ?? 0) * 0.875 : 40;
      if (upwardInput(pixels)) event.preventDefault();
    }
  }, [prepend, upwardInput]);

  useLayoutEffect(() => {
    firstRef.current = first;
    const scroller = ref.current;
    const anchor = anchorRef.current;
    if (!scroller || anchor === undefined) return;
    anchorRef.current = undefined;
    const rememberAnchor = () => {
      lastTopRef.current = scroller.scrollTop;
      if (id && !followingRef.current) positions.set(id, {first, top: scroller.scrollTop});
    };
    if (anchor === 'top') {
      const goHome = () => {
        scroller.scrollTop = 0;
        followingRef.current = false;
        rememberAnchor();
      };
      const waitForGrowth = followingRef.current && scroller.scrollTop === 0;
      goHome();
      if (waitForGrowth) {
        return afterScrollFrame(scroller, goHome, true);
      }
    } else {
      if (anchor === 'bottom') scroller.scrollTop = scroller.scrollHeight;
      else if (anchor.row?.isConnected) {
        const shift = anchor.row.getBoundingClientRect().top - anchor.top;
        scroller.scrollTop += shift;
      } else scroller.scrollTop = scroller.scrollHeight - anchor.bottomOffset;
      rememberAnchor();
    }
    if (anchor === 'bottom' && first) {
      const view = scroller.ownerDocument.defaultView!;
      const frame = view.requestAnimationFrame(fillHistory);
      return () => view.cancelAnimationFrame(frame);
    }
  }, [first, id, positions, fillHistory]);

  const completedJump = useRef<ActivityChatJump>(undefined);
  useLayoutEffect(() => {
    const scroller = ref.current;
    if (!ready || !id || !scroller || !jump || jumpIndex < 0 || completedJump.current === jump) return;
    if (first > jumpIndex) {
      setStart(jumpIndex);
      return;
    }
    return afterScrollFrame(scroller, () => {
      const target = transcript.current?.querySelector<HTMLElement>(
        `[data-activity-chat-anchor="${CSS.escape(jump.anchor)}"]`);
      if (!target) return;
      completedJump.current = jump;
      restoringRef.current = false;
      afterRestore.current = undefined;
      followingRef.current = false;
      target.scrollIntoView({block: 'center', inline: 'nearest', behavior: 'instant'});
      target.focus({preventScroll: true});
      lastTopRef.current = scroller.scrollTop;
      positions.set(id, {first, top: scroller.scrollTop});
    }, true);
  }, [id, ready, first, jump, jumpIndex, positions]);

  useEffect(() => {
    const scroller = ref.current;
    if (!id || !ready || !scroller) return;
    const saved = positions.get(id);
    lastTopRef.current = scroller.scrollTop;
    followingRef.current = saved === undefined;
    restoringRef.current = true;
    const view = scroller.ownerDocument.defaultView!;
    let stopRestore: (() => void) | undefined;
    let focusingEarlier = false;
    let touch: {x: number; y: number} | undefined;
    let queuedGesture = false;
    const preserveButtonFocus = (event: FocusEvent) => {
      focusingEarlier = event.target === earlier.current;
    };
    const clearButtonFocusScroll = () => { focusingEarlier = false; };
    const remember = () => {
      const {clientHeight, scrollTop} = scroller;
      if (!clientHeight) return;
      const movement = scrollTop - lastTopRef.current;
      if (!movement) return;
      const bottom = scroller.scrollHeight - clientHeight;
      const clamped = followingRef.current && viewportHeight.current > 0 && clientHeight > viewportHeight.current &&
        lastTopRef.current > bottom;
      lastTopRef.current = scrollTop;
      if (clamped) return;
      const remaining = bottom - scrollTop;
      const movedTowardHistory = movement < 0 && !focusingEarlier && remaining >= 1;
      clearButtonFocusScroll();
      if (restoringRef.current) {
        if (movedTowardHistory && !queuedGesture) queueUp(-movement);
        return;
      }
      const towardHistory = firstRef.current > 0 && movedTowardHistory && isNearHistoryEdge(scroller);
      if (remaining <= followThreshold && !towardHistory) {
        positions.delete(id);
        followingRef.current = true;
      } else if (movement < 0 || !followingRef.current) {
        positions.set(id, {first: firstRef.current, top: scrollTop});
        followingRef.current = false;
        if (towardHistory) prepend('page');
      }
    };
    const overHistory = (event: Event) =>
      !(event.target as Element).closest('.composer-area, dialog, .transcript-activity-preview');
    const requestUp = (pixels: number) => {
      clearButtonFocusScroll();
      if (restoringRef.current) queuedGesture = true;
      upwardInput(pixels);
    };
    const onWheel = (event: WheelEvent) => {
      if (!firstRef.current && !restoringRef.current) return;
      const unit = event.deltaMode === 1 ? 40 : event.deltaMode === 2 ? scroller.clientHeight : 1;
      if (!event.ctrlKey && event.deltaY < 0 &&
          -event.deltaY >= Math.abs(event.deltaX) && overHistory(event)) requestUp(-event.deltaY * unit);
    };
    const onTouchStart = (event: TouchEvent) => {
      touch = undefined;
      if ((firstRef.current || restoringRef.current) && event.touches.length === 1 && overHistory(event)) {
        const point = event.touches[0];
        touch = {x: point.clientX, y: point.clientY};
      }
    };
    const onTouchMove = (event: TouchEvent) => {
      if (!touch || event.touches.length !== 1) return;
      const {clientX: x, clientY: y} = event.touches[0];
      if (y - touch.y > Math.abs(x - touch.x)) requestUp(y - touch.y);
      touch.x = x;
      touch.y = y;
    };
    const jumpToLatest = (event: MouseEvent) => {
      if (!(event.target as Element).closest('.astryx-chat-layout-scroll-button button')) return;
      stopRestore?.();
      stopRestore = undefined;
      restoringRef.current = false;
      afterRestore.current = undefined;
      positions.delete(id);
      followingRef.current = true;
      lastTopRef.current = scroller.scrollTop;
    };
    stopRestore = afterScrollFrame(scroller, () => {
      if (!restoringRef.current) return;
      const requested = afterRestore.current;
      afterRestore.current = undefined;
      const up = requested && 'pixels' in requested ? requested.pixels : 0;
      const home = requested && 'mode' in requested && requested.mode === 'home';
      if (saved || up || home) {
        const top = home ? 0 : (saved?.top ?? scroller.scrollHeight - scroller.clientHeight) - up;
        scroller.scrollTo({top, behavior: 'instant'});
      }
      lastTopRef.current = scroller.scrollTop;
      restoringRef.current = false;
      if (saved || ((up || home) && !isNearBottom(scroller))) {
        followingRef.current = false;
        positions.set(id, {first: firstRef.current, top: scroller.scrollTop});
      }
      if (requested) {
        if ('mode' in requested) prepend(requested.mode);
        else if (isNearHistoryEdge(scroller)) prepend('page');
      } else {
        fillHistory();
      }
    });
    scroller.addEventListener('scroll', remember, {passive: true});
    scroller.addEventListener('focusin', preserveButtonFocus);
    scroller.addEventListener('focusout', clearButtonFocusScroll);
    scroller.addEventListener('pointerdown', clearButtonFocusScroll, {passive: true});
    scroller.addEventListener('wheel', onWheel, {passive: true});
    scroller.addEventListener('touchstart', onTouchStart, {passive: true});
    scroller.addEventListener('touchmove', onTouchMove, {passive: true});
    scroller.addEventListener('click', jumpToLatest, true);
    return () => {
      stopRestore?.();
      restoringRef.current = false;
      afterRestore.current = undefined;
      scroller.removeEventListener('scroll', remember);
      scroller.removeEventListener('focusin', preserveButtonFocus);
      scroller.removeEventListener('focusout', clearButtonFocusScroll);
      scroller.removeEventListener('pointerdown', clearButtonFocusScroll);
      scroller.removeEventListener('wheel', onWheel);
      scroller.removeEventListener('touchstart', onTouchStart);
      scroller.removeEventListener('touchmove', onTouchMove);
      scroller.removeEventListener('click', jumpToLatest, true);
    };
  }, [id, ready, positions, prepend, upwardInput, queueUp, fillHistory]);

  const hasEarlier = first > 0;
  useEffect(() => {
    const scroller = ref.current;
    const list = transcript.current;
    if (!ready || !hasEarlier || !scroller || !list) return;
    const observer = new ResizeObserver(fillHistory);
    observer.observe(scroller);
    observer.observe(list);
    return () => observer.disconnect();
  }, [ready, hasEarlier, fillHistory]);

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
    const view = scroller.ownerDocument.defaultView!;
    viewportHeight.current = scroller.clientHeight;
    let previousComposerHeight = composer.getBoundingClientRect().height;
    let frame = 0;
    const observer = new view.ResizeObserver(() => {
      const height = scroller.clientHeight;
      const composerHeight = composer.getBoundingClientRect().height;
      const resized = height !== viewportHeight.current;
      viewportHeight.current = height;
      const growth = composerHeight - previousComposerHeight;
      previousComposerHeight = composerHeight;
      if (!height || (!resized && growth <= 0) || restoringRef.current || !followingRef.current) return;

      const start = scroller.scrollTop;
      const bottom = scroller.scrollHeight - height;
      const gap = bottom - start;
      if (gap <= 0 || (!resized && gap > Math.ceil(growth))) return;

      view.cancelAnimationFrame(frame);
      frame = view.requestAnimationFrame(() => {
        frame = view.requestAnimationFrame(() => {
          if (restoringRef.current || !followingRef.current || scroller.scrollTop !== start) return;
          if (scroller.scrollHeight - scroller.clientHeight !== bottom) return;
          scroller.scrollTo({top: bottom, behavior: 'instant'});
          lastTopRef.current = scroller.scrollTop;
          positions.delete(id);
        });
      });
    });
    observer.observe(composer, {box: 'border-box'});
    observer.observe(scroller);
    return () => {
      observer.disconnect();
      view.cancelAnimationFrame(frame);
      viewportHeight.current = 0;
    };
  }, [id, ready, hasComposer, positions]);

  return {scroll: ref, transcript, first, earlier, revealHistory, showEarlier, onTranscriptClick, onTranscriptKeyDown};
}

function DelegatedTranscript({agent, positions, stopChild, openChildSession, thoughtStream}: {
  thoughtStream: ThoughtStreamPolicy;
  agent: DelegatedChild; positions: Map<string, ReadingPosition>;
  stopChild: (nodeId: number) => Promise<void>; openChildSession: (id: string) => void;
}) {
  const id = agent.childSessionId;
  const {useDelegatedTranscript} = useSlots();
  const {read: {data, error, streamingId}, retry} = useDelegatedTranscript(id);
  const [stopping, setStopping] = useState(false);
  const [stopError, setStopError] = useState<string>();
  const messages = data?.messages;
  const {scroll, transcript, first, earlier, showEarlier, onTranscriptClick, onTranscriptKeyDown} =
    useTranscriptScroll(id, Boolean(messages?.length), false, positions, messages);
  const model = data?.model ?? agent.summary?.model;
  const harness = agent.harness && (harnessNames[agent.harness] ?? agent.harness);

  async function stop() {
    if (stopping) return;
    setStopping(true);
    setStopError(undefined);
    try {
      await stopChild(agent.nodeId);
    } catch (cause) {
      setStopError(errorMessage(cause));
    } finally {
      setStopping(false);
    }
  }

  return <VStack as="section" role="tabpanel" aria-label={agent.title} gap={0} className="delegated-transcript">
    <HStack gap={2} wrap="wrap" vAlign="center" paddingInline={2} paddingBlock={1}>
      {harness && <Token size="sm" label={harness} />}
      <Token size="sm" label={model ?? 'Model not reported'} />
      {agent.delegatedAccess && <Token size="sm" label={agent.delegatedAccess} />}
      <Text type="supporting" role="status" color="secondary">
        {agent.waitingForInput ? 'Needs input' : agent.statusLabel}
      </Text>
      {data && <Button label="Open child session" variant="ghost" size="sm" onClick={() => openChildSession(id)} />}
      {agent.canStop && <Button label={stopping ? 'Stopping…' : 'Stop child'} variant="destructive" size="sm"
        isDisabled={stopping} onClick={() => void stop()} />}
    </HStack>
    {stopError && <Text type="supporting" role="alert">{stopError}</Text>}
    <ChatLayout ref={scroll} className="chat-layout" density="balanced" composer={null} onClick={onTranscriptClick}>
      <ChatMessageList ref={transcript} align="top" gap={4} aria-label="Delegated transcript"
        isStreaming={data?.working === true && !agent.waitingForInput} onKeyDown={onTranscriptKeyDown}>
        {!data && agent.running ? <Spinner label="Waiting for child transcript…" /> : error && !agent.output ? <ReadError message={error} retry={retry} /> : null}
        {!messages?.length && agent.output && <Text as="p">{agent.output}</Text>}
        {data && !messages?.length && <Text role="status" color="secondary">No transcript messages yet.</Text>}
        {first > 0 && <Button ref={earlier} label="Show earlier messages" variant="ghost" size="sm" onClick={showEarlier} />}
        {messages?.slice(first).map((message, index) =>
          <Message key={message.id} sessionId={id} {...message} thoughtStream={thoughtStream} autoExpandPreview={first + index === messages.length - 1}
            streaming={message.id === streamingId}
            working={data?.working === true && message.role === 'tool'} />)}
        {!!data?.decisions.length && <Text type="supporting" color="secondary">Open the child session to answer its pending input.</Text>}
      </ChatMessageList>
    </ChatLayout>
  </VStack>;
}

type ChatProps = {
  thoughtStream: ThoughtStreamPolicy;
  options: ConversationOptions;
  read: TranscriptRead;
  shown: boolean;
  detached: boolean;
  positions: Map<string, ReadingPosition>;
  needsInput: boolean;
  status?: string;
  isSummary: boolean;
  composer?: ReactNode;
  decisions?: ReactNode;
  retry: () => void;
};

function Conversation({options, read, shown, detached, positions, needsInput, status, isSummary, composer, decisions, retry, thoughtStream}: ChatProps) {
  const {ExtensionSlot, MobileHost, MobileNav, NewSessionControls, PendingMessage,
    useLiveTranscript, useOutgoing, useDelegatedChildren, useVoiceHistory, copyTranscriptMath,
    turnSurfaceReferences, voiceAnchors, stepChatTextSize} = useSlots();
  const {title, project, harness, workspace, compactNav, compactNew, topbarControls, openChildSession} = options;
  const {id, data, error: readFailed} = read;
  const current = useLiveTranscript();
  const live = current.id === id ? current : read;
  const messages = useOutgoing(live.data?.messages);
  const streamingId = live.streamingId;
  const {children, stop: stopChild} = useDelegatedChildren({session: id, visible: shown});
  const [childTab, setChildTab] = useState('parent');
  const selectedChild = children?.find(child => child.childSessionId === childTab);
  const jump = options.activityChatJump?.sessionId === id ? options.activityChatJump : undefined;
  useLayoutEffect(() => { if (jump) setChildTab('parent'); }, [jump]);
  const jumpIndex = useMemo(() => jump && messages ? messages.findIndex(row => row.id === jump.anchor) : -1,
    [jump, messages]);
  const parentVisible = shown && !selectedChild;
  const voiceHistory = useVoiceHistory(id);
  const working = data?.working ?? false;
  const mobile = options.mobileActions;
  const emptyState = id ? (
    <VStack gap={2} hAlign="center" className="chat-empty">
      {shown && <ExtensionSlot slot="chat.reviewBanner" sessionId={id} />}
      {data
        ? <Text color="secondary" role="status">{working ? 'Waiting for the first message…' : 'No messages yet'}</Text>
        : <Spinner label="Loading conversation…" />}
    </VStack>
  ) : (
    <VStack hAlign="center" className="chat-empty">
      <Heading level={2}>What should we work on?</Heading>
      {mobile && <HStack gap={2} wrap="wrap" hAlign="center" vAlign="center">
        <NewSessionControls mobile />
      </HStack>}
    </VStack>
  );
  const transcriptReady = data !== undefined;
  const hasMessages = Boolean(messages?.length || (transcriptReady && voiceHistory.length));
  const streamingVoice = transcriptReady && voiceHistory.some(block => !block.ended && block.turns.some(turn => !turn.isFinal));
  const {scroll, transcript, first, earlier, revealHistory, showEarlier, onTranscriptClick, onTranscriptKeyDown} =
    useTranscriptScroll(id, parentVisible && (hasMessages || Boolean(decisions)), Boolean(composer), positions,
      messages, jump, jumpIndex);
  const find = useConversationFind(parentVisible && Boolean(id && hasMessages), detached, transcript, scroll, revealHistory);
  useEffect(() => {
    const document = scroll.current?.ownerDocument;
    if (!parentVisible || !document) return;
    const copy = (event: ClipboardEvent) => copyTranscriptMath(event, document);
    document.addEventListener('copy', copy);
    return () => document.removeEventListener('copy', copy);
  }, [detached, scroll, parentVisible]);
  const cwd = live.data?.cwd ?? data?.cwd;
  const previousGalleries = useRef<{id: string; map: ReadonlyMap<string, readonly SurfaceReferenceItem[]>}>(undefined);
  const galleries = useMemo(() => {
    if (!id || id.startsWith('peer:') || !messages) return emptyGalleries;
    const previous = previousGalleries.current?.id === id ? previousGalleries.current.map : undefined;
    const next = turnSurfaceReferences(messages, {working, cwd, previous});
    previousGalleries.current = {id, map: next};
    return next;
  }, [id, messages, working, cwd]);
  const messageRows = useMemo(() => {
    if (!messages) return;
    const latest = thoughtStream.expandLatest ? latestToolIndex(messages) : -1;
    const groupHistory = thoughtStream.groupHistory;
    const anchors = transcriptReady && voiceHistory.length ? voiceAnchors(messages, voiceHistory) : undefined;
    const rows: ReactNode[] = [];
    const appendVoice = (start: number, end = start) => {
      if (!anchors) return;
      for (let index = start; index <= end; index++) {
        const blocks = anchors.get(index);
        if (blocks) for (const block of blocks) rows.push(<VoiceHistoryBlock key={block.token} block={block} />);
      }
    };
    appendVoice(first - 1);
    for (let index = first; index < messages.length; index++) {
      const message = messages[index];
      if (message.role === 'sending' || message.role === 'queued') {
        rows.push(<PendingMessage key={message.id} {...message} />);
        continue;
      }
      if (!id) continue;
      const history = groupHistory && activityHistory(messages, index, latest);
      if (history) {
        rows.push(<ActivityHistory key={`history:${thoughtStream.key}:${message.id}`} messages={messages} sessionId={id} thoughtStream={thoughtStream}
          start={index} {...history} working={working} target={index <= jumpIndex && jumpIndex < history.end ? jump : undefined} />);
        appendVoice(index, history.end - 1);
        index = history.end - 1;
        continue;
      }
      const key = `${index === latest ? 'latest' : 'row'}:${message.id}`;
      const row = <Message key={key} sessionId={id} {...message}
        thoughtStream={index === jumpIndex ? thoughtStream.anchorPolicy : thoughtStream}
        streaming={message.id === streamingId}
        surfaces={galleries.get(message.id)}
        autoExpandPreview={index === latest || isLatestNotice(messages, index)} working={working && message.role === 'tool'} />;
      rows.push(index === jumpIndex ? <ChatSource key={key} anchor={message.id}>{row}</ChatSource> : row);
      appendVoice(index);
    }
    return rows;
  }, [id, first, messages, streamingId, working, PendingMessage, transcriptReady, voiceHistory, jump, jumpIndex, galleries, thoughtStream]);

  const toast = useToast();
  const bindChatZoom = useCallback((node: HTMLDivElement | null) => {
    if (!node || !shown) return;
    return bindTileZoom(node, direction => {
      void stepChatTextSize(direction).catch(cause => toast({body: `Could not set Chat zoom: ${errorMessage(cause)}`, type: 'error'}));
    });
  }, [shown, toast]);

  return (
    <Layout ref={bindChatZoom} tabIndex={-1} height="fill" role="main" padding={0} className="conversation" header={
      <LayoutHeader hasDivider padding={0} className="chat-header">
        <HStack gap={3} vAlign="center" className="chat-header-row" data-existing-session={Boolean(id)}>
          {compactNav}
          <StackItem size="fill" className="chat-details">
            {mobile ? <VStack gap={0} className="mobile-title">
              <Heading level={1} className="chat-title" maxLines={1}>{title}</Heading>
              <MobileHost project={project || (id?.startsWith('peer:') ? 'Remote workspace' : 'Workspace')} />
            </VStack> : <SessionContext id={id} title={<Heading level={1} className="chat-title" maxLines={1}>{title}</Heading>}
              project={project} harness={harness}
              context={data} workspace={workspace} isSummary={isSummary} />}
          </StackItem>
          {!mobile && !selectedChild && topbarControls}
          {!selectedChild && status && (
            <Text type="supporting" color="secondary" role="status" className="chat-status"
              data-tone={['Error', 'Disconnected', 'Unavailable'].includes(status) ? 'error' : needsInput ? 'waiting' : undefined}>{status}</Text>
          )}
          {!mobile && find.trigger}
          {compactNew}
          {mobile && <MobileNav id={id} title={title} actions={mobile}
            openProjects={options.openProjects} find={find.show}>
            <SessionContext id={id} project={project} harness={harness}
              context={data} workspace={workspace} />
            {!selectedChild && topbarControls}
          </MobileNav>}
        </HStack>
        {find.panel}
        {jump && jumpIndex === -1 && transcriptReady && !read.revalidating && parentVisible &&
          <Text role="status" type="supporting" color="secondary">That activity source is no longer available in Chat.</Text>}
        {Boolean(children?.length) && <HStack paddingInline={2}>
          <TabList aria-label="Delegated sessions" size="sm" overflow="scroll" value={selectedChild?.childSessionId ?? 'parent'}
            onChange={setChildTab}>
            <Tab value="parent" label="Parent session" />
            {children?.map(child => <Tab key={child.childSessionId} value={child.childSessionId} label={child.title} />)}
          </TabList>
        </HStack>}
      </LayoutHeader>
    } content={
      <LayoutContent padding={0} isScrollable={false} className="chat-content">
        {id && shown && selectedChild ? <DelegatedTranscript key={selectedChild.childSessionId} agent={selectedChild}
          positions={positions} stopChild={stopChild} openChildSession={openChildSession} thoughtStream={thoughtStream} /> : (
        <ChatLayout
          ref={scroll}
          className="chat-layout"
          onClick={onTranscriptClick}
          density="balanced"
          emptyState={emptyState}
          composer={composer}
        >
          {hasMessages || decisions || readFailed ? (
            <ChatMessageList ref={transcript} align="top" gap={4} aria-label="Transcript"
              isStreaming={streamingVoice || (working && !needsInput)}
              onKeyDown={onTranscriptKeyDown}>
              {readFailed && <ReadError message={readFailed} retry={retry} />}
              {first > 0 && <Button ref={earlier} label="Show earlier messages" variant="ghost" size="sm" onClick={showEarlier} />}
              {messageRows}
              {decisions}
              {id && shown && <ExtensionSlot slot="chat.reviewBanner" sessionId={id} />}
            </ChatMessageList>
          ) : null}
        </ChatLayout>
        )}
      </LayoutContent>
    } />
  );
}

type RenderConversationTile = (tile: Exclude<Tile, 'sidebar'>, visible: ReadonlySet<Tile>, detached: boolean) => ReactNode;
const ConversationTileContext = createContext<RenderConversationTile | null>(null);

export function ConversationTile({tile, visible, detached}: {tile: Exclude<Tile, 'sidebar'>; visible: ReadonlySet<Tile>; detached: boolean}) {
  return useContext(ConversationTileContext)!(tile, visible, detached);
}

export function ConversationTilesProvider({options, children}: {options: ConversationOptions; children: ReactNode}) {
  const {Composer, DecisionCards, LiveVoice, ExtensionSlot, VoiceHistory,
    useSelectedTranscript, useConversationStatus, useThoughtStream} = useSlots();
  const {id, focusRequest, editor, answer} = options;
  const {read, retry, outputRate} = useSelectedTranscript(id);
  const [positions] = useState(() => new Map<string, ReadingPosition>());
  const {data, error: readFailed, revalidating} = read;
  const [signal, setSignal] = useState<VoiceSignal | null>(null);
  const [voiceLabel, setVoiceLabel] = useState<string>();
  const voiceAfter = useMemo(() => {
    const messages = data?.messages;
    if (!messages) return;
    for (let index = messages.length - 1; index >= 0; index--) {
      const message = messages[index];
      if (message.role !== 'queued' && message.role !== 'sending') return message.id;
    }
  }, [data?.messages]);
  const decisions = data?.decisions;
  const {needsInput, status} = useConversationStatus(read);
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
  const thoughtStream = useThoughtStream();
  const decision = usePaneSlot();
  const decisionSlot = decisions?.length ? <section className="decision-slot" ref={decision.attach} /> : null;
  const portals = (
    <>
      {createPortal(<Composer read={read}
        voice={<VStack ref={voice.attach} gap={0} className="live-voice-slot" />}
        signal={signal}
        voiceTrigger={<HStack ref={voiceTrigger.attach} gap={0} className="session-control-voice-slot" />}
        voiceLabel={voiceLabel} outputRate={outputRate} editor={editor} rotateWords={thoughtStream.rotateWords} />, composer.host)}
      {decisions?.length ? createPortal(<>
        <DecisionCards decisions={decisions} onAnswer={answer} />
        {id && <ExtensionSlot slot="decisions.accessory" sessionId={id} />}
      </>, decision.host, id) : null}
    </>
  );

  function renderTile(tile: Exclude<Tile, 'sidebar'>, visible: ReadonlySet<Tile>, detached: boolean) {
    const composerSlot = <>
      {id && <ExtensionSlot slot="composer.accessory" sessionId={id} />}
      <section ref={composer.attach} />
      {!detached && createPortal(<LiveVoice session={id} controlsHost={voiceTrigger.host} after={voiceAfter}
        transcriptReady={data !== undefined && !revalidating} onSignal={setSignal}
        onLabel={setVoiceLabel} />, voice.host)}
    </>;
    const shown = visible.has(tile);
    switch (tile) {
      case 'chat':
        return <Conversation key={id} options={options} read={read} shown={shown} detached={detached} positions={positions}
          thoughtStream={thoughtStream}
          needsInput={needsInput} status={status} isSummary={visible.has('composer')} retry={retry}
          composer={shown && !visible.has('composer') ? composerSlot : undefined}
          decisions={shown && !visible.has('decisions') ? decisionSlot : undefined} />;
      case 'composer':
        return (
          <section className="standalone-composer" aria-label="Session composer">
            <Text type="supporting" color="secondary" maxLines={1} className="pane-session-title">{options.title}</Text>
            {shown && (
              <>
                {readFailed && !visible.has('chat') && !visible.has('decisions') && <ReadError message={readFailed} retry={retry} />}
                <VStack gap={0} className="standalone-composer-context">
                  <SessionContext id={id} project={options.project} harness={options.harness}
                    context={data} workspace={options.workspace} />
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
                  {readFailed && !visible.has('chat') && <ReadError message={readFailed} retry={retry} />}
                  {decisionSlot}
                  {id ? <ExtensionSlot slot="chat.reviewBanner" sessionId={id} empty={!decisionSlot && !readFailed && (data
                    ? <Text color="secondary" role="status">No pending decisions.</Text>
                    : <Spinner label="Loading decisions…" />)} />
                    : <Text color="secondary" role="status">No pending decisions.</Text>}
                </>
              )}
            </VStack>
          </section>
        );
    }
  }

  return <VoiceHistory>
    <ConversationTileContext.Provider value={renderTile}>{children}{portals}</ConversationTileContext.Provider>
  </VoiceHistory>;
}
