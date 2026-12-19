import {useSlots} from '../../../app/shared/slots';
// Copyright (c) Meta Platforms, Inc. and affiliates.

import {useId, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {BottomSheet} from '@astryxdesign/core/BottomSheet';
import {Icon} from '@astryxdesign/core/Icon';
import {VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {ComposerIcon} from '../../../ui/ComposerIcons';
import {modelMark} from './ModelMarks';
import type {ModelPickerOptionPlan} from './modelIdentity';

interface MobileModelSheetProps {
  isDefaultOpen: boolean;
  modelLabel: string | null;
  effortLabel: string | null;
  models: readonly ModelPickerOptionPlan[];
  hasSearch: boolean;
  feedback?: {text: string; error: boolean};
  model: string;
  onModel: (value: string) => void;
  efforts: readonly {value: string; label: string}[];
  effort: string;
  onEffort: (value: string) => void;
  effortNote?: string;
  isDisabled: boolean;
  isEffortDisabled: boolean;
}

export function MobileModelSheet({
  isDefaultOpen,
  modelLabel,
  effortLabel,
  models,
  hasSearch,
  feedback,
  model,
  onModel,
  efforts,
  effort,
  onEffort,
  effortNote,
  isDisabled,
  isEffortDisabled,
}: MobileModelSheetProps) {
  const {SheetTitle} = useSlots();
  const [open, setOpen] = useState(isDefaultOpen);
  const [query, setQuery] = useState('');
  const modelHeadingId = useId();
  const effortHeadingId = useId();

  const close = () => {
    setOpen(false);
    setQuery('');
  };

  const trimmedQuery = hasSearch ? query.trim().toLowerCase() : '';
  const isFiltering = trimmedQuery.length > 0;
  const filteredModels = isFiltering
    ? models.filter(
        item =>
          item.isAction ||
          item.searchLabel.toLowerCase().includes(trimmedQuery),
      )
    : models;
  const hasMatchingModel = isFiltering && filteredModels.some(item => !item.isAction);

  return (
    <>
      {modelLabel !== null && (
        <Button
          label={`Model: ${modelLabel}`}
          variant="ghost"
          size="sm"
          className="session-control-trigger mobile-model-trigger"
          aria-haspopup="dialog"
          aria-expanded={open}
          icon={<ComposerIcon name="model" />}
          endContent={<ComposerIcon name="down" />}
          onClick={() => setOpen(true)}
        >
          {modelLabel}
        </Button>
      )}
      {effortLabel !== null && (
        <Button
          label={`Reasoning effort: ${effortLabel}`}
          variant="ghost"
          size="sm"
          className="session-control-trigger mobile-model-trigger"
          aria-haspopup="dialog"
          aria-expanded={open}
          icon={<ComposerIcon name="effort" />}
          endContent={<ComposerIcon name="down" />}
          onClick={() => setOpen(true)}
        >
          {effortLabel}
        </Button>
      )}
      <BottomSheet label="Model & reasoning" isOpen={open} height={hasSearch ? 'tall' : 'hug'} onOpenChange={next => { if (!next) close(); }}>
        <VStack gap={3} className="mobile-model-sheet-body">
          <SheetTitle title="Model & reasoning" close={close} />
          {feedback && <Text role={feedback.error ? 'alert' : 'status'} type="supporting">{feedback.text}</Text>}
          {models.length > 0 && (
            <VStack as="section" gap={2} aria-labelledby={modelHeadingId}>
              <Text type="supporting" color="secondary" as="h3" id={modelHeadingId}>
                Model
              </Text>
              {hasSearch && (
                <TextInput
                  label="Search models"
                  isLabelHidden
                  placeholder="Search models"
                  size="md"
                  value={query}
                  onChange={setQuery}
                  autoComplete="off"
                  hasSpellCheck={false}
                />
              )}
              {isFiltering && !hasMatchingModel && (
                <Text role="status" color="secondary">
                  No matching models
                </Text>
              )}
              {filteredModels.length > 0 && (
                <List aria-label="Model" edge="flush" density="compact" className="mobile-model-list">
                  {filteredModels.map(item => {
                    const selected = !item.isAction && item.value === model;
                    return (
                      <ListItem
                        key={item.value}
                        label={item.displayLabel}
                        description={item.description}
                        startContent={item.isAction ? undefined : modelMark(item.brand)}
                        endContent={selected ? <Icon icon="check" size="sm" /> : undefined}
                        isSelected={selected}
                        isDisabled={isDisabled}
                        onClick={() => onModel(item.value)}
                      />
                    );
                  })}
                </List>
              )}
            </VStack>
          )}
          {efforts.length > 0 && (
            <VStack as="section" gap={2} aria-labelledby={effortHeadingId}>
              <Text type="supporting" color="secondary" as="h3" id={effortHeadingId}>
                Reasoning effort
              </Text>
              {efforts.length > 4 || efforts.some(item => item.label.length > 7) ? (
                <List aria-label="Reasoning effort" edge="flush" density="compact">
                  {efforts.map(item => <ListItem key={item.value} label={item.label} isSelected={item.value === effort}
                    endContent={item.value === effort ? <Icon icon="check" size="sm" /> : undefined}
                    isDisabled={isEffortDisabled} onClick={() => onEffort(item.value)} />)}
                </List>
              ) : <SegmentedControl
                label="Reasoning effort"
                size="md"
                layout="fill"
                value={effort}
                isDisabled={isEffortDisabled}
                onChange={onEffort}
              >
                {efforts.map(item => (
                  <SegmentedControlItem key={item.value} value={item.value} label={item.label} />
                ))}
              </SegmentedControl>}
              {effortNote ? (
                <Text type="supporting" color="secondary">
                  {effortNote}
                </Text>
              ) : null}
            </VStack>
          )}
          <Button
            label="Done"
            variant="primary"
            size="lg"
            width="100%"
            onClick={close}
          />
        </VStack>
      </BottomSheet>
    </>
  );
}
