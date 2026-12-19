import {fitsUtf8} from '../../../app/shared/validation';
import type {HostPromptAnswer} from './api';

export const TOOLS_REFRESH_MS = 3_000;

const CONTROL = /[\u0000-\u001f\u007f-\u009f]/u;
export const LONE_SURROGATE = /[\uD800-\uDFFF]/u;

export const MAX_HOST_PATHS = 64;

export function hostPathError(paths: readonly string[], path: string): string | undefined {
  if (paths.length >= MAX_HOST_PATHS) return `At most ${MAX_HOST_PATHS} paths are allowed.`;
  if (!fitsUtf8(path, 1024)) return 'Allowed paths cannot exceed 1024 bytes.';
  if (!path.startsWith('/') || /\/\.\.(?:\/|$)/.test(path)) return 'Use an absolute path without “..” segments.';
  if (path.trim() !== path || CONTROL.test(path) || LONE_SURROGATE.test(path)) return 'Invalid allowed path';
  if (paths.includes(path)) return 'path is already allowed';
}

export function hostPromptAnswer(value: unknown): HostPromptAnswer {
  if (value !== 'Trust' && value !== 'Reject') throw new TypeError('Invalid host question answer');
  return value;
}
