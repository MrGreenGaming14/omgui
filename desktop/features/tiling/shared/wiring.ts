import {DETACHED_DOCUMENT_RESOURCE_TYPES, type LayoutState} from './api';
import {readLayout} from './layout';

export const DETACHED_DOCUMENT_URL = 'about:blank';

export function isDetachedDocumentResourceType(resourceType: string): resourceType is (typeof DETACHED_DOCUMENT_RESOURCE_TYPES)[number] {
  return (DETACHED_DOCUMENT_RESOURCE_TYPES as readonly string[]).includes(resourceType);
}

export function parseLayout(raw: unknown): LayoutState | null {
  return readLayout(raw, false);
}
