import type {SurfacePreviewTarget} from '../shared/api';
import type {ReactNode} from 'react';

export interface SurfaceReferenceItem {
  readonly target: SurfacePreviewTarget;
  readonly label: string;
}

export type SurfaceGalleryProps = {
  session: string; references: readonly {target: SurfacePreviewTarget; label: string}[];
};

export type SurfaceReferenceProps = {
  session: string; target: SurfacePreviewTarget; description: string; fallback?: ReactNode; className?: string;
};
