import {useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type RefObject} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, StackItem} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {matchShortcut} from './keymap';
import {findTranscriptMatches} from './transcriptFind';

const matchesName = 'omgui-transcript-matches';
const activeName = 'omgui-transcript-active-match';

function scrollDelta(start: number, end: number, near: number, far: number) {
  if (far <= near || start >= near && end <= far) return 0;
  return start - near - Math.max(0, (far - near - (end - start)) / 2);
}

function revealMatch(range: Range, scroller: HTMLElement, view: Window) {
  // A hit can be in a wrapped bubble, a horizontally scrolling code block,
  // or a scrolling output preview. Reveal the text, not the containing row.
  const start = range.commonAncestorContainer;
  let bounds = range.getBoundingClientRect();
  for (let box = start.nodeType === Node.ELEMENT_NODE ? start as Element : start.parentElement; box; box = box.parentElement) {
    const outer = box === scroller;
    const overflowX = !outer && box.scrollWidth > box.clientWidth;
    const overflowY = outer || box.scrollHeight > box.clientHeight;
    if (overflowX || overflowY) {
      const style = view.getComputedStyle(box);
      const viewport = box.getBoundingClientRect();
      const left = viewport.left + box.clientLeft;
      const top = viewport.top + box.clientTop;
      let bottom = top + box.clientHeight;
      if (outer) {
        const composerTop = scroller.querySelector('.composer-area')?.getBoundingClientRect().top;
        if (composerTop !== undefined) bottom = Math.min(bottom, composerTop);
      }
      const dx = overflowX && /^(auto|scroll)$/.test(style.overflowX)
        ? scrollDelta(bounds.left, bounds.right, left, left + box.clientWidth) : 0;
      const dy = outer || overflowY && /^(auto|scroll)$/.test(style.overflowY)
        ? scrollDelta(bounds.top, bounds.bottom, top, bottom) : 0;
      if (dx || dy) {
        box.scrollBy({left: dx, top: dy, behavior: 'instant'});
        if (!outer) bounds = range.getBoundingClientRect();
      }
    }
    if (outer) break;
  }
}

export function useConversationFind(enabled: boolean, detached: boolean,
  list: RefObject<HTMLElement | null>, scroll: RefObject<HTMLElement | null>, revealHistory: () => void) {
  const [query, setQuery] = useState<string | null>(null);
  const [status, setStatus] = useState({index: 0, count: 0});
  const index = useRef(0);
  const move = useRef<((offset: number) => void) | null>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const returnFocus = useRef<HTMLElement | null>(null);
  const panelId = useId();
  const open = enabled && query !== null;
  if (!enabled && query !== null) setQuery(null);

  const openFind = useCallback(() => {
    if (input.current) {
      input.current.focus({preventScroll: true});
      input.current.select();
      return;
    }
    const doc = trigger.current?.ownerDocument;
    const view = doc?.defaultView;
    const active = doc?.activeElement;
    returnFocus.current = view && active instanceof view.HTMLElement && active !== doc?.body ? active : null;
    index.current = 0;
    revealHistory();
    setQuery('');
  }, [revealHistory]);

  function closeFind() {
    const prior = returnFocus.current;
    returnFocus.current = null;
    setQuery(null);
    const restore = prior?.ownerDocument === trigger.current?.ownerDocument && prior?.getClientRects().length
      ? prior : trigger.current;
    restore?.focus({preventScroll: true});
  }

  // Docking moves the stable chat portal to a different document.
  useEffect(() => {
    if (!enabled) return;
    const doc = scroll.current?.ownerDocument;
    const view = doc?.defaultView;
    if (!doc || !view) return;
    const platform = view.navigator.platform;
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (matchShortcut(event, {platform})?.id !== 'conversation.find') return;
      event.preventDefault();
      openFind();
    };
    doc.addEventListener('keydown', onKeyDown);
    return () => doc.removeEventListener('keydown', onKeyDown);
  }, [enabled, detached, openFind, scroll]);

  useLayoutEffect(() => {
    if (open) input.current?.focus({preventScroll: true});
  }, [open]);

  useLayoutEffect(() => {
    const scope = list.current;
    const scroller = scroll.current;
    const view = scope?.ownerDocument.defaultView;
    if (!enabled || !query || !scope || !scroller || !view) return;
    const registry = view.CSS.highlights;
    const matchesHighlight = new view.Highlight();
    const activeHighlight = new view.Highlight();
    activeHighlight.priority = 1;
    registry.set(matchesName, matchesHighlight);
    registry.set(activeName, activeHighlight);
    let matches: Range[] = [];

    const show = (jump: boolean) => {
      activeHighlight.clear();
      const active = matches[index.current];
      if (active) {
        activeHighlight.add(active);
        if (jump) revealMatch(active, scroller, view);
      }
      const current = index.current;
      const count = matches.length;
      setStatus(previous => previous.index === current && previous.count === count ? previous : {index: current, count});
    };

    const refresh = (jump: boolean) => {
      const before = matches[index.current];
      matches = findTranscriptMatches(scope, query);
      const retained = before ? matches.findIndex(range => range.startContainer === before.startContainer
        && range.startOffset === before.startOffset && range.endContainer === before.endContainer
        && range.endOffset === before.endOffset) : -1;
      index.current = retained >= 0 ? retained : Math.min(index.current, Math.max(0, matches.length - 1));
      matchesHighlight.clear();
      for (const match of matches) matchesHighlight.add(match);
      show(jump || !before);
    };

    move.current = offset => {
      if (!matches.length) return;
      index.current = (index.current + offset + matches.length) % matches.length;
      show(true);
    };
    const observer = new view.MutationObserver(() => refresh(false));
    observer.observe(scope, {subtree: true, childList: true, characterData: true, attributes: true,
      attributeFilter: ['hidden', 'open', 'inert', 'aria-hidden', 'class', 'style']});
    refresh(true);
    return () => {
      observer.disconnect();
      move.current = null;
      registry.delete(matchesName);
      registry.delete(activeName);
    };
  }, [enabled, detached, list, query, scroll]);

  function onFindKey(event: KeyboardEvent<HTMLElement>) {
    if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey
      || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      closeFind();
    } else if (event.key === 'Enter' && event.target === input.current) {
      event.preventDefault();
      move.current?.(event.shiftKey ? -1 : 1);
    }
  }

  const hasMatches = Boolean(query && status.count);
  return {
    show: enabled ? {open: openFind, input, trigger} : undefined,
    trigger: enabled && <Button ref={trigger} label="Find" aria-label="Find in conversation"
      icon={<Icon icon="search" size="sm" />} variant="ghost" size="sm" aria-expanded={open}
      aria-controls={open ? panelId : undefined} onClick={open ? closeFind : openFind} onKeyDown={open ? onFindKey : undefined} />,
    panel: open && <HStack id={panelId} role="search" aria-label="Conversation" className="conversation-find"
      gap={1} vAlign="center" paddingBlockEnd={2} onKeyDown={onFindKey}>
      <StackItem size="fill" className="conversation-find-field">
        <TextInput ref={input} label="Find in conversation" isLabelHidden placeholder="Find in conversation"
          type="search" width="100%" autoComplete="off" hasSpellCheck={false} value={query}
          onChange={value => {
            if (value === query) return;
            index.current = 0;
            setQuery(value);
          }} />
      </StackItem>
      <Text type="supporting" color="secondary" hasTabularNumbers role="status" className="conversation-find-status">
        {query && (status.count ? `${status.index + 1} of ${status.count}` : 'No matches')}
      </Text>
      <Button label="Previous match" isIconOnly icon={<Icon icon="arrowUp" size="sm" />} size="sm" variant="ghost"
        isDisabled={!hasMatches} onClick={() => move.current?.(-1)} />
      <Button label="Next match" isIconOnly icon={<Icon icon="arrowDown" size="sm" />} size="sm" variant="ghost"
        isDisabled={!hasMatches} onClick={() => move.current?.(1)} />
      <Button label="Close find" isIconOnly icon={<Icon icon="close" size="sm" />} size="sm" variant="ghost" onClick={closeFind} />
    </HStack>,
  };
}
