import {useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode} from 'react';
import {Text} from '@astryxdesign/core/Text';

export type ComposerSuggestion = {key: string; label: string; description?: string};
type Popup = 'commands' | 'files' | null;
type Selection = {popup: NonNullable<Popup>; key: string};
type Surface = 'options' | 'status' | null;

type SuggestionKey = Pick<KeyboardEvent<HTMLTextAreaElement>,
  'key' | 'defaultPrevented' | 'altKey' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'repeat'> & {
  nativeEvent: Pick<KeyboardEvent['nativeEvent'], 'isComposing' | 'keyCode'>;
};

export function suggestionKeyAction(event: SuggestionKey, surface: Surface) {
  if (!surface || event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey
    || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
  if (event.key === 'Escape') return event.repeat ? 'consume' : 'dismiss';
  if (surface !== 'options') return;
  switch (event.key) {
    case 'ArrowUp': return 'previous';
    case 'ArrowDown': return 'next';
    case 'Tab':
    case 'Enter': return event.repeat ? 'consume' : 'accept';
  }
}

export function suggestionIndex(rows: readonly ComposerSuggestion[], popup: Popup, selection: Selection | null, step = 0) {
  if (!popup || !rows.length) return -1;
  const index = selection?.popup === popup ? rows.findIndex(row => row.key === selection.key) : -1;
  return (rows.length + Math.max(0, index) + step) % rows.length;
}

export function suggestionScrollOffset(top: number, bottom: number, viewportTop: number, height: number) {
  if (!height) return 0;
  if (top < viewportTop || bottom - top > height) return Math.floor(top - viewportTop);
  return Math.max(0, Math.ceil(bottom - viewportTop - height));
}

function revealOption(list: HTMLUListElement, option: HTMLLIElement) {
  const {top, bottom} = option.getBoundingClientRect();
  const viewportTop = list.getBoundingClientRect().top + list.clientTop;
  const offset = suggestionScrollOffset(top, bottom, viewportTop, list.clientHeight);
  if (offset) list.scrollTop += offset;
}

function isVisible(list: HTMLUListElement, option: HTMLLIElement) {
  const viewportTop = list.getBoundingClientRect().top + list.clientTop;
  const {top, bottom} = option.getBoundingClientRect();
  return list.clientHeight > 0 && top >= viewportTop - 1 && bottom <= viewportTop + list.clientHeight + 1;
}

type ComposerSuggestions = {
  listbox: ReactNode;
  controls: string | undefined;
  activeDescendant: string | undefined;
  onKeyDown(event: KeyboardEvent<HTMLTextAreaElement>): boolean;
};

export function useComposerSuggestions({rows, popup, status, accept, dismiss}: {
  rows: readonly ComposerSuggestion[];
  popup: Popup;
  status?: string;
  accept: (row: ComposerSuggestion) => void;
  dismiss: () => void;
}): ComposerSuggestions {
  const listboxId = useId();
  const popupRef = useRef<HTMLElement>(null);
  const listRef = useRef<HTMLUListElement>(null);
  const optionRef = useRef<HTMLLIElement>(null);
  const [selection, setSelection] = useState<Selection | null>(null);
  const selected = rows[suggestionIndex(rows, popup, selection)];
  // Do not resurrect an old highlight when a filter or popup later comes back.
  if (selection && (selection.popup !== popup || selection.key !== selected?.key)) setSelection(null);
  const hasList = selected !== undefined;
  const statusMessage = popup ? status : undefined;
  const surface: Surface = hasList ? 'options' : statusMessage ? 'status' : null;
  const hasPopup = surface !== null;
  const optionId = (key: string) => `${listboxId}-option-${encodeURIComponent(key)}`;
  const activeDescendant = hasList ? optionId(selected.key) : undefined;

  useLayoutEffect(() => {
    const overlay = popupRef.current;
    const anchor = overlay?.parentElement;
    if (!overlay || !anchor) return;
    const clippingAncestors: HTMLElement[] = [];
    for (let element: HTMLElement | null = anchor; element; element = element.parentElement) {
      if (getComputedStyle(element).overflowY !== 'visible') clippingAncestors.push(element);
    }
    const fit = () => {
      let top = 0;
      for (const element of clippingAncestors) {
        top = Math.max(top, element.getBoundingClientRect().top + element.clientTop);
      }
      // The popup's bottom is anchored in CSS, independent of its current height.
      const height = Math.max(0, Math.floor(overlay.getBoundingClientRect().bottom - top));
      overlay.style.setProperty('--composer-suggestions-available-height', `${height}px`);
      if (listRef.current && optionRef.current) revealOption(listRef.current, optionRef.current);
    };
    fit();
    const resize = new ResizeObserver(fit);
    resize.observe(anchor);
    for (const element of clippingAncestors) {
      resize.observe(element);
      element.addEventListener('scroll', fit, {passive: true});
    }
    window.addEventListener('resize', fit);
    return () => {
      resize.disconnect();
      for (const element of clippingAncestors) element.removeEventListener('scroll', fit);
      window.removeEventListener('resize', fit);
    };
  }, [hasPopup]);

  useLayoutEffect(() => {
    if (listRef.current && optionRef.current) revealOption(listRef.current, optionRef.current);
  }, [activeDescendant, rows, statusMessage]);

  function onKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    const action = suggestionKeyAction(event, surface);
    if (!action || !popup) return false;
    let accepted: ComposerSuggestion | undefined;
    if (action === 'previous' || action === 'next') {
      const step = action === 'previous' ? -1 : 1;
      setSelection(current => ({popup, key: rows[suggestionIndex(rows, popup, current, step)].key}));
    } else if (action === 'accept') {
      const list = listRef.current;
      const option = optionRef.current;
      if (selected && list && option && option.id === activeDescendant && isVisible(list, option)) {
        accepted = selected;
      } else if (event.key === 'Tab') {
        return false;
      }
      // Keep Enter from sending while the visible list has an offscreen selection.
    }
    event.preventDefault();
    event.stopPropagation();
    if (action === 'dismiss') dismiss();
    if (accepted) accept(accepted);
    return true;
  }

  const listbox = hasPopup ? (
    <section ref={popupRef} className="composer-suggestions-popup" onWheel={event => event.stopPropagation()}>
      {hasList && (
        <ul id={listboxId} ref={listRef} role="listbox" aria-label={popup === 'commands' ? 'Commands' : 'Project files'}
          className="composer-suggestions-listbox">
          {rows.map(row => {
            const id = optionId(row.key);
            const active = row.key === selected.key;
            const descriptionId = row.description ? `${id}:description` : undefined;
            return (
              <li key={row.key} id={id} ref={active ? optionRef : undefined} role="option" aria-selected={active}
                aria-label={row.label} aria-describedby={descriptionId} className="composer-suggestion-option"
                onMouseDown={event => event.preventDefault()} onClick={() => accept(row)}>
                <Text type="inherit" className="composer-suggestion-label">{row.label}</Text>
                {descriptionId && <Text id={descriptionId} type="supporting" color="secondary" className="composer-suggestion-description">{row.description}</Text>}
              </li>
            );
          })}
        </ul>
      )}
      {statusMessage && <Text as="p" role="status" type="supporting" color="secondary" className="composer-suggestions-status"
        onMouseDown={event => event.preventDefault()}>{statusMessage}</Text>}
    </section>
  ) : null;

  return {listbox, controls: hasList ? listboxId : undefined, activeDescendant, onKeyDown};
}
