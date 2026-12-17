import {useLayoutEffect, useRef, useState, type KeyboardEvent, type RefObject} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';

export type PickerAction = {
  id: string;
  label: string;
  description?: string;
  run: () => void;
};

export function CommandPicker({title, actions, dialog, onDismiss}: {
  title: string;
  actions: readonly PickerAction[];
  dialog: RefObject<HTMLDialogElement | null>;
  onDismiss: () => void;
}) {
  const [query, setQuery] = useState('');
  const search = useRef<HTMLInputElement>(null);
  const terms = query.trim().toLocaleLowerCase().split(/\s+/).filter(Boolean);
  const filtered = terms.length ? actions.filter(({label, description}) => {
    const text = `${label} ${description ?? ''}`.toLocaleLowerCase();
    return terms.every(term => text.includes(term));
  }) : actions;

  useLayoutEffect(() => {
    const element = dialog.current!;
    element.showModal();
    search.current?.focus({preventScroll: true});
    return () => { if (element.open) element.close(); };
  }, [dialog]);

  function dismiss() {
    dialog.current?.close();
    onDismiss();
  }

  function activate(action: PickerAction) {
    dismiss();
    action.run();
  }

  function onKeyDown(event: KeyboardEvent<HTMLDialogElement>) {
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.ctrlKey || event.metaKey || event.altKey) return;
    const fromSearch = event.target === search.current;
    if (event.key === 'Enter' && fromSearch && filtered[0]) {
      event.preventDefault();
      activate(filtered[0]);
    } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      const choices = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('.workbench-command-results button'));
      const index = choices.findIndex(button => button === event.target);
      if ((!fromSearch && index === -1) || !choices.length) return;
      event.preventDefault();
      const next = event.key === 'ArrowDown' ? index + 1 : (fromSearch ? choices.length - 1 : index - 1);
      (choices[next] ?? search.current)?.focus();
    }
  }

  return <dialog ref={dialog} className="workbench-command-picker" aria-label={title} onKeyDown={onKeyDown}
    onCancel={event => { event.preventDefault(); dismiss(); }}>
    <VStack gap={2}>
      <HStack vAlign="center" hAlign="between" gap={2}>
        <Text as="h2">{title}</Text>
        <Button label="Close" size="sm" variant="ghost" onClick={dismiss} />
      </HStack>
      <TextInput ref={search} label={`Search ${title.toLocaleLowerCase()}`} isLabelHidden placeholder="Search…"
        autoComplete="off" hasSpellCheck={false} value={query} onChange={setQuery} width="100%" />
      <VStack className="workbench-command-results" gap={0}>
        {filtered.map(action => <HStack key={action.id} vAlign="center" hAlign="between" gap={2}>
          <Button className="workbench-command-choice" size="sm" variant="ghost" width="100%"
            label={action.label} onClick={() => activate(action)} />
          {action.description && <Text type="supporting" color="secondary" className="workbench-command-detail">{action.description}</Text>}
        </HStack>)}
        {!filtered.length && <Text role="status" color="secondary">{query.trim() ? 'No matches' : 'No actions available'}</Text>}
      </VStack>
    </VStack>
  </dialog>;
}
