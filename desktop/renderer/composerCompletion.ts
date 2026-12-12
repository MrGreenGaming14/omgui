import type {ComposerCommand} from '../shared/api';
import type {SessionControlState} from '../shared/sessionControls';
import type {ComposerSuggestion} from './ComposerSuggestions';
import {unavailableOmpSessionCommand} from './promptDraft';

export interface CompletionToken {
  start: number;
  end: number;
  query: string;
  argument?: ModelCommand;
}

const commandName = /^\S+$/u;
export const modelRoleCommand = {name: 'role', description: 'Choose a model role'} satisfies ComposerCommand;
export const draftModelCommands: readonly ComposerCommand[] = [
  {name: 'model', aliases: ['models'], description: 'Choose the model for the next session'},
  {name: 'switch', description: 'Choose the model for the next session'},
  modelRoleCommand,
  {name: 'effort', description: 'Choose the model’s reasoning effort for the next session'},
];
type ModelCommand = 'model' | 'switch' | 'role' | 'effort';
const modelArgumentPrefix = /^([ \t]*\/([a-z]+)[ \t]+)(\S*)$/iu;
const modelCommandPrefix = /^[ \t]*\/([a-z]+)(?=[ \t\r\n]|$)/iu;

function modelCommand(name: string): ModelCommand | undefined {
  switch (name.toLowerCase()) {
    case 'models': return 'model';
    case 'model': return 'model';
    case 'switch': return 'switch';
    case 'role': return 'role';
    case 'effort': return 'effort';
  }
}

function supportsArgument(command: string, commands: readonly ComposerCommand[]): boolean {
  const name = command.toLowerCase();
  return commands.some(row => row.name.toLowerCase() === name || row.aliases?.some(alias => alias.toLowerCase() === name));
}
const slashPrefix = /^(\s*)\/(\S*)$/u;
const slashSuffix = /^\S*/u;
const maxCommandToken = 768;

export function slashCompletion(text: string, start: number, end: number, commands: readonly ComposerCommand[] = draftModelCommands): CompletionToken | null {
  if (start !== end || start > maxCommandToken) return null;
  const prefix = text.slice(0, start);
  const match = slashPrefix.exec(prefix);
  const argument = !match && modelArgumentPrefix.exec(prefix);
  const name = argument ? modelCommand(argument[2]) : undefined;
  if (!match && !(argument && name && supportsArgument(argument[2], commands))) return null;
  const tail = slashSuffix.exec(text.slice(start, start + maxCommandToken))![0];
  end += tail.length;
  if (text[end] && !/\s/u.test(text[end])) return null;
  return match ? {start: match[1].length, end, query: match[2]}
    : argument && name ? {start: argument[1].length, end, query: argument[3], argument: name} : null;
}

export function sameCompletion(a: CompletionToken, b: CompletionToken) {
  return a.start === b.start && a.end === b.end && a.query === b.query && a.argument === b.argument;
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

type ArgumentChoices = Pick<SessionControlState, 'models' | 'roles'> & {efforts: readonly string[]};

export function modelArgumentSuggestions(token: CompletionToken, {models, roles, efforts}: ArgumentChoices): ComposerSuggestion[] {
  const query = token.query.toLowerCase();
  const match = (value: string) => value.toLowerCase().startsWith(query);
  if (token.argument === 'role' || token.argument === 'effort') {
    return (token.argument === 'role' ? roles : efforts).filter(match).map(label => ({key: label, label}));
  }
  const colon = query.indexOf(':');
  if (colon >= 0) {
    const model = models.find(row => row.id.toLowerCase() === query.slice(0, colon));
    return model?.efforts.filter(level => level.toLowerCase().startsWith(query.slice(colon + 1)))
      .map(level => ({key: `${model.id}:${level}`, label: `${model.id}:${level}`, description: model.name})) ?? [];
  }
  if (query.startsWith('@')) {
    return roles.filter(role => `@${role}`.toLowerCase().startsWith(query))
      .map(role => ({key: `@${role}`, label: `@${role}`, description: 'Model role'}));
  }
  return models.filter(({id, name}) => match(id) || match(id.slice(id.indexOf('/') + 1)) || name.toLowerCase().includes(query))
    .map(({id, name}) => ({key: id, label: id, description: name === id ? undefined : name}));
}

export function draftModelCommand(text: string): ModelCommand | undefined {
  const name = modelCommandPrefix.exec(text)?.[1];
  return name ? modelCommand(name) : undefined;
}

export function draftModelSelection(text: string, choices: ArgumentChoices):
    {kind: 'model' | 'role' | 'effort'; value: string; modelEffort?: string} | null {
  const match = /^[ \t]*\/([a-z]+)[ \t]+(\S+)[ \t]*$/iu.exec(text);
  const kind = match && modelCommand(match[1]);
  if (!match || !kind) return null;
  const value = match[2];
  if (kind === 'role' || kind === 'effort') {
    return (kind === 'role' ? choices.roles : choices.efforts).includes(value) ? {kind, value} : null;
  }
  if (value.startsWith('@')) return choices.roles.includes(value.slice(1)) ? {kind: 'role', value: value.slice(1)} : null;
  const colon = value.indexOf(':');
  const id = colon < 0 ? value : value.slice(0, colon);
  const model = choices.models.find(row => row.id === id);
  if (!model) return null;
  if (colon < 0) return {kind: 'model', value: id};
  const modelEffort = value.slice(colon + 1);
  return model.efforts.includes(modelEffort) ? {kind: 'model', value: id, modelEffort} : null;
}
