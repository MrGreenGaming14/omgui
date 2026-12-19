import type {InspectedImage} from '../shared/api';

export type ChatImageProps = {name: string} & (
  | {file: File; session?: never; imageKey?: never}
  | {file?: never; session: string; imageKey: string}
);

export type ImageInspectorProps = {
  label: string; alt: string; load: LoadImage; preview?: boolean;
};
export type LoadImage = () => ImageRequest;

export type ImageRequest = Promise<InspectedImage | null>;
