import type {ComposerCommand} from '../shared/api';
import type {ComposerSuggestion} from './ComposerSuggestions';
import {unavailableOmpSessionCommand} from './promptDraft';

export interface CompletionToken {
  start: number;
  end: number;
  query: string;
}

const commandName = /^\S+$/u;
const slashPrefix = /^(\s*)\/(\S*)$/u;
const slashSuffix = /^\S*/u;
const maxCommandToken = 256;

export function slashCompletion(text: string, start: number, end: number): CompletionToken | null {
  if (start !== end || start > maxCommandToken) return null;
  const match = slashPrefix.exec(text.slice(0, start));
  if (!match) return null;
  const tail = slashSuffix.exec(text.slice(start, start + maxCommandToken))![0];
  end += tail.length;
  if (text[end] && !/\s/u.test(text[end])) return null;
  return {start: match[1].length, end, query: match[2]};
}

export function sameCompletion(a: CompletionToken, b: CompletionToken) {
  return a.start === b.start && a.end === b.end && a.query === b.query;
}

export function completionInsertion(text: string, token: CompletionToken, value: string) {
  return text[token.end] && /\s/u.test(text[token.end]) ? value : `${value} `;
}

export function commandSuggestions(commands: readonly ComposerCommand[], query: string, ompSession: boolean): ComposerSuggestion[] {
  const needle = query.toLowerCase();
  const seen = new Set<string>();
  const rows: ComposerSuggestion[] = [];
  // `/resume` and `/branch` are omp session controls the desktop composer cannot
  // dispatch; other harnesses treat them as ordinary prompt text.
  if (ompSession && unavailableOmpSessionCommand(`/${needle}`)) return rows;
  for (const {name, aliases, description} of commands) {
    if (name.startsWith('/') || !commandName.test(name) || seen.has(name)) continue;
    if (!name.toLowerCase().startsWith(needle) && !aliases?.some(alias => alias.toLowerCase().startsWith(needle))) continue;
    const label = `/${name}`;
    if (ompSession && unavailableOmpSessionCommand(label)) continue;
    seen.add(name);
    rows.push({key: name, label, description});
  }
  return rows;
}
