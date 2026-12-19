import type {ComponentType} from 'react';
import type {ProjectFileLinkProps} from '../../files/renderer/api';
import type {ImageInspectorProps} from '../../images/renderer/api';
import type {MarkdownPluginEntry} from '@astryxdesign/core/Markdown/plugins';
import type {SurfaceReferenceProps} from '../../surfaces/renderer/api';
import type {ToolPreviewProps} from '../../tools/renderer/api';
import {createSlots} from '../../../ui/slots';

import type {ActivityPreview, MessageActivity} from '../../../app/shared/api';

import type {FullOutputActionProps} from '../../full-output/renderer/api';
import type {ExtensionSlotProps} from '../../extensions/renderer/api';

export interface TranscriptSlots {
  ExtensionSlot: ComponentType<ExtensionSlotProps>;
  FullOutputAction: ComponentType<FullOutputActionProps>;
  filePreviewLineCounts(preview: ActivityPreview, status: MessageActivity['status']):
    {added?: number; removed?: number; source: 'write' | 'request' | 'diff'} | undefined;
  ImageInspector: ComponentType<ImageInspectorProps>;
  codeFences?: {pattern: RegExp; plugins: readonly MarkdownPluginEntry[]};
  ProjectFileLink: ComponentType<ProjectFileLinkProps>;
  SurfaceReference: ComponentType<SurfaceReferenceProps>;
  ToolPreview: ComponentType<ToolPreviewProps>;
}

export const {SlotContext, useSlots, provide: provideTranscript} = createSlots<TranscriptSlots>();
