import type {ComponentType} from 'react';
import type {ProjectFileLinkProps} from '../../features/files/renderer/api';
import type {ImageInspectorProps} from '../../features/images/renderer/api';
import type {MermaidPreviewProps} from '../../features/mermaid/renderer/api';
import type {SurfaceReferenceProps} from '../../features/surfaces/renderer/api';
import type {ToolPreviewProps} from '../../features/tools/renderer/api';
import {createSlots, type SharedSlots} from '../slots';

export interface TranscriptSlots extends Pick<SharedSlots, 'FullOutputAction'> {
  ImageInspector: ComponentType<ImageInspectorProps>;
  MermaidPreview: ComponentType<MermaidPreviewProps>;
  ProjectFileLink: ComponentType<ProjectFileLinkProps>;
  SurfaceReference: ComponentType<SurfaceReferenceProps>;
  ToolPreview: ComponentType<ToolPreviewProps>;
}

export const {SlotContext, useSlots, provide: provideTranscript} = createSlots<TranscriptSlots>();
