// Copyright (c) Meta Platforms, Inc. and affiliates.

import {useId, useMemo, useRef, useState, type KeyboardEvent} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Card} from '@astryxdesign/core/Card';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {CheckboxList, CheckboxListItem} from '@astryxdesign/core/CheckboxList';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {RadioList, RadioListItem} from '@astryxdesign/core/RadioList';
import {Heading, Text} from '@astryxdesign/core/Text';
import {TextArea} from '@astryxdesign/core/TextArea';
import {TextInput} from '@astryxdesign/core/TextInput';
import type {PendingDecision} from '../shared/api';
import {MessageContent} from './ConversationContent';

type DecisionProps = {
  decision: PendingDecision;
  onAnswer: (values: string[], reason: string) => Promise<void>;
};
type ControlsProps = {
  decision: PendingDecision;
  disabled: boolean;
  submit: (values: string[], reason?: string) => void;
};
type Option = PendingDecision['options'][number];

function DecisionError({children}: {children: string}) {
  return <Text role="alert" as="p" display="block" style={{color: 'var(--color-text-error)'}}>{children}</Text>;
}

const declineValues = ['deny', 'no', 'reject'];

// The harness says what "Allow for this session" would remember; the card must not guess or imply
// a wider grant than the label it would send.
function rememberNote(scope: string | null): string | undefined {
  if (!scope) return undefined;
  if (scope === 'file') return 'Allow for this session remembers this file.';
  if (scope === 'target') return 'Allow for this session remembers this target.';
  if (scope === 'tool') return 'Allow for this session remembers this tool.';
  const folder = scope.startsWith('directory: ') ? scope.slice('directory: '.length).trim() : '';
  return folder ? `Allow for this session remembers the folder ${folder}.` : undefined;
}

function ChoiceInputs({label, description, options, multi, required, disabled, value, onChange, onConfirm}: {
  label: string;
  description?: string;
  options: Option[];
  multi: boolean;
  required: boolean;
  disabled: boolean;
  value: string[];
  onChange: (values: string[]) => void;
  onConfirm?: () => void;
}) {
  if (multi) {
    return (
      <CheckboxList label={label} description={description} isRequired={required} isOptional={!required} isDisabled={disabled}
        value={value} onChange={onChange}>
        {options.map(option => <CheckboxListItem key={option.value} label={option.label} value={option.value} />)}
      </CheckboxList>
    );
  }
  const lastNumber = Math.min(options.length, 9);
  const hint = onConfirm && lastNumber > 0
    ? `With a choice focused, press ${lastNumber === 1 ? '1' : `1–${lastNumber}`} to select, then Enter to submit.`
    : undefined;
  return (
    <RadioList label={label} description={description && hint ? `${description} ${hint}` : description || hint}
      isRequired={required} isOptional={!required} isDisabled={disabled}
      value={value[0] ?? ''} onChange={choice => onChange(choice === '' ? [] : [choice])}
      onKeyDown={onConfirm && (event => {
        if (disabled || event.defaultPrevented || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 ||
          event.repeat || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
        const target = event.target as HTMLInputElement;
        if (!target.matches('input[type="radio"]') || target !== target.ownerDocument.activeElement) return;
        if (event.key === 'Enter' && target.checked && target.value !== '') {
          event.preventDefault();
          onConfirm();
        } else if (/^[1-9]$/.test(event.key)) {
          const option = options[Number(event.key) - 1];
          if (!option) return;
          const radio = event.currentTarget.querySelector<HTMLInputElement>(`input[type="radio"][value="${CSS.escape(option.value)}"]`);
          if (!radio) return;
          event.preventDefault();
          radio.focus();
          radio.click();
        }
      })}>
      {!required && <RadioListItem label="No selection" value="" />}
      {options.map(option => <RadioListItem key={option.value} label={option.label} value={option.value} />)}
    </RadioList>
  );
}

function QuestionControls({decision, disabled, submit}: ControlsProps) {
  const [selected, setSelected] = useState<string[]>([]);
  const [written, setWritten] = useState('');
  const hasOptions = decision.options.length > 0;
  // Use local keys for selection so an offered empty string remains a valid answer.
  const options = decision.options.map((option, index) => ({label: option.label, value: String(index)}));
  return (
    <VStack gap={3}>
      {hasOptions && (
        <VStack gap={2} hAlign="start">
          <ChoiceInputs label={decision.multi ? 'Choose one or more answers' : 'Choose an answer'}
            options={options} multi={decision.multi} required disabled={disabled} value={selected} onChange={setSelected} />
          <Button label="Send selection" variant="primary" isDisabled={disabled || selected.length === 0}
            onClick={() => submit(decision.options.filter((_, index) => selected.includes(String(index))).map(option => option.value))} />
        </VStack>
      )}
      <TextArea label={hasOptions ? 'Or write your own answer' : 'Your answer'}
        value={written} onChange={setWritten} isDisabled={disabled} />
      <HStack gap={2} wrap="wrap">
        <Button label={hasOptions ? 'Send written answer' : 'Send answer'} variant={hasOptions ? 'secondary' : 'primary'}
          isDisabled={disabled || !written.trim()} onClick={() => submit([written])} />
        <Button label="Skip question" variant="ghost" isDisabled={disabled} onClick={() => submit([])} />
      </HStack>
    </VStack>
  );
}

function EditorControls({decision, disabled, submit}: ControlsProps) {
  const [draft, setDraft] = useState(decision.body);
  return (
    <VStack gap={3}>
      <TextArea label="Text to send" value={draft} onChange={setDraft} rows={8} isDisabled={disabled} />
      <HStack gap={2} wrap="wrap">
        <Button label="Send text" variant="primary" isDisabled={disabled} onClick={() => submit([draft])} />
        <Button label="Cancel editor" variant="ghost" isDisabled={disabled} onClick={() => submit([])} />
      </HStack>
    </VStack>
  );
}

function focusNumberedChoice(event: KeyboardEvent<HTMLElement>, scope: ParentNode | null = event.currentTarget) {
  if (!scope || event.defaultPrevented || event.repeat || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey ||
      event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 || !/^[1-9]$/.test(event.key)) return;
  const button = scope.querySelector<HTMLButtonElement>(
    `[data-approval-choices] button[aria-keyshortcuts="${event.key}"]:enabled`);
  if (!button) return;
  event.preventDefault();
  // Moving focus is reversible. Only the button's normal activation answers.
  button.focus();
}

function ReviewControls({decision, disabled, submit}: ControlsProps) {
  const [reason, setReason] = useState('');
  const [draft, setDraft] = useState<string | null>(null);
  const plan = decision.kind === 'plan';
  if (decision.options.length === 0) return <DecisionError>No response choices are available for this request.</DecisionError>;
  if (draft !== null) {
    return (
      <VStack gap={3}>
        <TextArea label="Revised plan" value={draft} onChange={setDraft} rows={8} isDisabled={disabled} />
        <HStack gap={2} wrap="wrap">
          <Button label="Approve revised plan" variant="primary" isDisabled={disabled || !draft.trim()}
            onClick={() => submit(['edit'], draft)} />
          <Button label="Cancel edits" variant="ghost" isDisabled={disabled} onClick={() => setDraft(null)} />
        </HStack>
      </VStack>
    );
  }
  const numbered = decision.kind === 'approval';
  return (
    <VStack gap={3}>
      {decision.options.some(option => declineValues.includes(option.value)) && (
        <TextArea label={plan ? 'Reason for rejecting' : 'Reason for denying'} isOptional rows={2}
          value={reason} onChange={setReason} isDisabled={disabled} />
      )}
      <HStack gap={2} wrap="wrap" role={numbered ? 'group' : undefined} aria-label={numbered ? 'Approval choices' : undefined}
        data-approval-choices={numbered || undefined} onKeyDown={numbered ? focusNumberedChoice : undefined}>
        {decision.options.map((option, index) => {
          const shortcut = numbered && index < 9 ? String(index + 1) : undefined;
          return (
            <Button key={option.value} label={option.label} variant="secondary" isDisabled={disabled}
              aria-label={shortcut ? option.label : undefined} aria-keyshortcuts={shortcut}
              icon={shortcut && <kbd aria-hidden="true">{shortcut}</kbd>}
              onClick={() => {
                if (plan && option.value === 'edit') setDraft(decision.body);
                else submit([option.value], declineValues.includes(option.value) ? reason : '');
              }} />
          );
        })}
      </HStack>
    </VStack>
  );
}

type FieldValue = boolean | string | string[];
type Field = {name: string; label: string; description?: string; required: boolean} & (
  | {kind: 'choice' | 'choices'; options: Option[]; values: unknown[]; initial: string[]}
  | {kind: 'string' | 'number' | 'integer'; initial: string}
  | {kind: 'boolean'; initial: boolean}
);

function record(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function choiceEntries(prop: unknown): {label: string; value: unknown}[] | undefined {
  if (!record(prop)) return;
  const label = (value: unknown) => typeof value === 'string' ? value : JSON.stringify(value) ?? '';
  if (Array.isArray(prop.enum)) return prop.enum.map(value => ({value, label: label(value)}));
  const variants = prop.oneOf ?? prop.anyOf;
  if (Array.isArray(variants) && variants.length > 0 && variants.every(item => record(item) && Object.hasOwn(item, 'const'))) {
    return variants.map(({const: value, title}) => ({value, label: typeof title === 'string' ? title : label(value)}));
  }
}

function parseFields(source: string | null): Field[] {
  const schema: unknown = source === null ? null : JSON.parse(source);
  if (!record(schema) || !record(schema.properties)) throw new Error('The request did not provide a valid form schema.');
  const required = Array.isArray(schema.required) ? new Set(schema.required) : undefined;
  return Object.entries(schema.properties).map(([name, prop]): Field => {
    if (!record(prop)) throw new Error(`The field “${name}” has an invalid definition.`);
    const field = {
      name,
      label: typeof prop.title === 'string' ? prop.title : name,
      description: typeof prop.description === 'string' ? prop.description : undefined,
      required: required?.has(name) ?? false,
    };
    const declaredType = Array.isArray(prop.type) ? prop.type.filter(type => type !== 'null') : [prop.type ?? 'string'];
    const [type] = declaredType;
    const ownChoices = choiceEntries(prop);
    const multi = !ownChoices && type === 'array';
    const choices = ownChoices ?? (multi ? choiceEntries(prop.items) : undefined);
    if (choices) {
      const defaults = new Set((multi && Array.isArray(prop.default) ? prop.default : [prop.default]).map(value => JSON.stringify(value)));
      return {
        ...field,
        kind: multi ? 'choices' : 'choice',
        options: choices.map(({label}, index) => ({label, value: String(index)})),
        values: choices.map(({value}) => value),
        initial: choices.flatMap(({value}, index) => defaults.has(JSON.stringify(value)) ? [String(index)] : []),
      };
    }
    if (declaredType.length === 1) {
      if (type === 'boolean') return {...field, kind: type, initial: prop.default === true};
      if (type === 'string' || type === 'number' || type === 'integer') {
        return {...field, kind: type, initial: prop.default == null ? '' : String(prop.default)};
      }
    }
    throw new Error(`The field “${field.label}” uses an unsupported type.`);
  });
}

function fieldAnswer(field: Field, value: FieldValue): unknown {
  let answer: unknown;
  if (Array.isArray(value) && (field.kind === 'choice' || field.kind === 'choices')) {
    if (value.length > 0) {
      answer = field.kind === 'choice' ? field.values[Number(value[0])] : value.map(i => field.values[Number(i)]);
    }
  } else if (typeof value === 'boolean') {
    answer = value;
  } else if (typeof value === 'string' && value.trim()) {
    if (field.kind === 'integer' || field.kind === 'number') {
      const raw = value.trim();
      const number = Number(raw);
      const valid = field.kind === 'integer'
        ? /^[+-]?\d+$/.test(raw) && Number.isSafeInteger(number)
        : /^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(raw) && Number.isFinite(number);
      if (!valid) throw new Error(`“${field.label}” needs ${field.kind === 'integer' ? 'a whole number in the supported range' : 'a number'}.`);
      answer = number;
    } else {
      answer = value;
    }
  }
  if (answer === undefined && field.required) throw new Error(`“${field.label}” is required.`);
  return answer;
}

function errorText(error: unknown) {
  return (error instanceof Error ? error.message : String(error)) || 'Unknown error.';
}

function FormControls({decision, disabled, submit}: ControlsProps) {
  const schema = useMemo(() => {
    try {
      const fields = parseFields(decision.fields);
      const required = fields.find(field => field.required);
      const keyboardChoice = required?.kind === 'choice' && !fields.some(field => field !== required && field.required)
        ? required : undefined;
      return {fields, keyboardChoice, error: null};
    } catch (error) {
      return {fields: null, keyboardChoice: undefined, error: errorText(error)};
    }
  }, [decision.fields]);
  const [edits, setEdits] = useState(() => new Map<string, FieldValue>());
  const [validation, setValidation] = useState('');
  const read = (field: Field) => edits.get(field.name) ?? field.initial;
  function sendForm() {
    if (!schema.fields) return;
    const entries: [string, unknown][] = [];
    try {
      for (const field of schema.fields) {
        const value = fieldAnswer(field, read(field));
        if (value !== undefined) entries.push([field.name, value]);
      }
    } catch (error) {
      setValidation(errorText(error));
      return;
    }
    setValidation('');
    submit([JSON.stringify(Object.fromEntries(entries))]);
  }
  return (
    <VStack gap={3}>
      {schema.fields?.map(field => {
        const value = read(field);
        const setValue = (next: FieldValue) => {
          setEdits(current => new Map(current).set(field.name, next));
          setValidation('');
        };
        const props = {label: field.label, description: field.description, isDisabled: disabled};
        if (Array.isArray(value) && (field.kind === 'choice' || field.kind === 'choices')) {
          return <ChoiceInputs key={field.name} label={field.label} description={field.description} options={field.options}
            multi={field.kind === 'choices'} required={field.required} disabled={disabled} value={value} onChange={setValue}
            onConfirm={field === schema.keyboardChoice ? sendForm : undefined} />;
        }
        if (typeof value === 'boolean') {
          return <CheckboxInput key={field.name} {...props} value={value} onChange={setValue} />;
        }
        if (field.kind === 'string') {
          return <TextArea key={field.name} {...props} isRequired={field.required}
            rows={2} value={String(value)} onChange={setValue} />;
        }
        return <TextInput key={field.name} {...props} isRequired={field.required}
          value={String(value)} onChange={setValue} />;
      })}
      {schema.error && <DecisionError>{schema.error}</DecisionError>}
      {validation && <DecisionError>{validation}</DecisionError>}
      <HStack gap={2} wrap="wrap">
        <Button label="Submit form" variant="primary" isDisabled={disabled || !schema.fields} onClick={sendForm} />
        <Button label="Skip form" variant="ghost" isDisabled={disabled} onClick={() => submit([])} />
      </HStack>
    </VStack>
  );
}

const controlByKind: Record<string, typeof ReviewControls> = {
  approval: ReviewControls,
  question: QuestionControls,
  plan: ReviewControls,
  editor: EditorControls,
  form: FormControls,
};

function DecisionRequest({decision, onAnswer}: DecisionProps) {
  const titleId = useId();
  const dispatched = useRef(false);
  const [status, setStatus] = useState<'ready' | 'sending' | 'sent'>('ready');
  const [error, setError] = useState('');
  async function submit(values: string[], reason = '') {
    if (dispatched.current) return;
    dispatched.current = true;
    setStatus('sending');
    setError('');
    try {
      await onAnswer(values, reason);
      setStatus('sent');
    } catch (error) {
      dispatched.current = false;
      setStatus('ready');
      setError(`Could not send your response: ${errorText(error)}`);
    }
  }
  const cancelled = decision.status === 'cancelled';
  const controls = {decision, disabled: cancelled || status !== 'ready', submit};
  const Controls = Object.hasOwn(controlByKind, decision.kind) ? controlByKind[decision.kind] : undefined;
  return (
    <section aria-labelledby={titleId}>
      <Card data-omgui-recipe={!cancelled && status === 'ready' ? 'container.attention' : undefined}>
        <VStack gap={3}>
          <Heading id={titleId} level={3}>{decision.title.trim() || 'Input requested'}</Heading>
          {decision.target && (
            <HStack gap={2} vAlign="center" wrap="wrap">
              <Text type="label" color="secondary">File</Text>
              <Text type="code" style={{overflowWrap: 'anywhere'}}>{decision.target}</Text>
            </HStack>
          )}
          {decision.body && decision.kind !== 'editor' && (
            decision.kind === 'approval' ? (
              <Text as="p" display="block" type="code" style={{whiteSpace: 'pre-wrap', overflowWrap: 'anywhere'}}>
                {decision.body}
              </Text>
            ) : <MessageContent role={decision.kind === 'plan' ? 'assistant' : 'system'} text={decision.body} />
          )}
          {!cancelled && decision.kind === 'approval' && rememberNote(decision.sessionScope) && (
            <Text type="supporting" color="secondary">{rememberNote(decision.sessionScope)}</Text>
          )}
          {cancelled
            ? <Text role="status" type="supporting">{decision.reason || 'This request was cancelled.'}</Text>
            : <>
                {Controls ? <Controls {...controls} /> : <DecisionError>This request type is not supported.</DecisionError>}
                {status !== 'ready' && <Text type="supporting" role="status">{status === 'sending' ? 'Sending response…' : 'Response sent.'}</Text>}
                {error && <DecisionError>{error}</DecisionError>}
              </>}
        </VStack>
      </Card>
    </section>
  );
}

export function DecisionCards({decisions, onAnswer}: {
  decisions: readonly PendingDecision[];
  onAnswer: (id: string, values: string[], reason: string) => Promise<void>;
}) {
  const approvals = decisions.reduce((count, decision) =>
    count + Number(decision.kind === 'approval' && decision.status !== 'cancelled' && decision.options.length > 0), 0);
  const unambiguous = approvals === 1;
  return (
    <>
      {decisions.map(decision => <DecisionRequest key={decision.id} decision={decision}
        onAnswer={(values, reason) => onAnswer(decision.id, values, reason)} />)}
      {approvals > 0 && (
        // Keep one neutral backward Tab stop after all cards, not before another card's Skip.
        <Text as="p" type="supporting" color="secondary" tabIndex={0} className="approval-shortcut-hint"
          onKeyDown={unambiguous ? event => focusNumberedChoice(event, event.currentTarget.parentElement) : undefined}>
          {unambiguous
            ? 'Numbers stay as text while typing. Tab or Shift+Tab to this hint or a choice, press its number, then Enter.'
            : 'Numbers stay as text while typing. Tab to a choice on the approval you want, press its number, then Enter.'}
        </Text>
      )}
    </>
  );
}
