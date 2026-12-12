import {
  isValidControlId, isValidProfileSlug, type ButtonAction, type PreparedButton, type ProfileButton, type ProfileOrigin,
} from '../shared/profiles';
import {builtinShortcutFor, isPaneShortcut, parseShortcut, sameShortcut, type KeyChord, type LayoutShortcutId} from './keymap';
import {resolveTileId, type Tile} from '../shared/layout';

// The step grammar of `omgui_button_script::parse_step`: `<kind>: <text>`, `set: key=value`
// or a palette command ID.
const UNARY_STEP_KINDS = [
  'prompt', 'insert', 'shell', 'open', 'close', 'focus', 'theme', 'profile', 'notify', 'copy',
] as const satisfies readonly Exclude<ButtonAction['kind'], 'command' | 'set'>[];
type UnaryStepKind = (typeof UNARY_STEP_KINDS)[number];
const THEME_OVERRIDE_KEY_RE = /^[a-z][a-z0-9_]*(?:\.[a-z0-9_]+)+$/;
const MAX_THEME_OVERRIDE_VALUE_BYTES = 4096;
/** The only command an unapproved imported button may run (`check_command` in the Rust runtime). */
const IMPORTED_ALLOWED_COMMAND = 'tab.diff';

export type ParsedButtonStep =
  | {kind: 'empty'}
  | {kind: 'malformedSet'; raw: string}
  | {kind: 'nestedButton'; raw: string}
  | {kind: 'set'; key: string; value: string; raw: string}
  | {kind: UnaryStepKind; value: string; raw: string}
  | {kind: 'command'; id: string; raw: string};

export type MappedButtonAction =
  | {kind: 'prompt'; text: string}
  | {kind: 'insert'; text: string}
  | {kind: 'openTile'; tile: Tile}
  | {kind: 'closeTile'; tile: Tile}
  | {kind: 'focusTile'; tile: Tile}
  | {kind: 'closeActiveTile'}
  | {kind: 'maximizeActivePane'}
  | {kind: 'resetLayout'}
  | {kind: 'layoutCommand'; command: LayoutShortcutId}
  | {kind: 'sessionNew'}
  | {kind: 'sessionStep'; direction: 'next' | 'previous'}
  | {kind: 'projectStep'; direction: 'next' | 'previous'}
  | {kind: 'sidebarSearch'}
  | {kind: 'toggleSessionPin'}
  | {kind: 'showKeymap'}
  | {kind: 'openPage'; page: 'Configs'}
  | {kind: 'theme'; id: string}
  | {kind: 'themeOverride'; key: string; value: string}
  | {kind: 'profile'; slug: string}
  | {kind: 'notify'; text: string}
  | {kind: 'copy'; text: string}
  | {kind: 'shell'; index: number}
  | {kind: 'interruptSession'}
  | {kind: 'focusComposer'}
  | {kind: 'noop'};

/**
 * A mapped step. `command` is the palette command the Rust runtime checks for imported
 * profiles; `privileged` steps (prompts) need confirmation there.
 */
export type StepMappingResult =
  | {mappable: true; raw: string; action: MappedButtonAction; command: string | null; privileged: boolean}
  | {mappable: false; raw: string; reason: string};

/** What the editor and keymap list say about a button without compiling it. */
export interface ButtonEligibility {
  runnable: boolean;
  /** A Rhai script or file must compile in the native step before it is known runnable. */
  checkedOnRun: boolean;
  summary: string;
  reasons: string[];
}

/** The result of mapping every native action before any of them runs. */
export type PreparedButtonAnalysis =
  | {runnable: false; actions: MappedButtonAction[]; reason: string}
  | {
    runnable: true;
    actions: MappedButtonAction[];
    unmappable: Extract<StepMappingResult, {mappable: false}>[];
    needsConfirmation: boolean;
  };

export interface RendererActionHost {
  /** Brackets one button run so navigation applies to the actions that follow it. */
  beginButtonRun(): void;
  endButtonRun(): void;
  openTile(tile: Tile): void;
  closeTile(tile: Tile): void;
  focusTile(tile: Tile): void;
  closeActiveTile(): void;
  maximizeActivePane(): void;
  resetLayout(): void;
  runLayoutCommand(command: LayoutShortcutId): void;
  newSession(): void;
  stepSession(direction: 'next' | 'previous'): void;
  stepProject(direction: 'next' | 'previous'): void;
  focusSidebarSearch(): void;
  toggleSessionPin(): Promise<void>;
  showKeymap(): void;
  openPage(page: 'Configs'): void;
  insertDraft(text: string): void;
  sendPrompt(text: string): Promise<void>;
  selectTheme(id: string): Promise<void>;
  setThemeOverride(key: string, value: string): Promise<void>;
  switchProfile(slug: string): Promise<void>;
  notify(text: string): void;
  copyText(text: string): Promise<void>;
  interruptSession(): Promise<void>;
  focusComposer(): void;
  /** Runs the already-approved shell action at this index; the host never takes a command or cwd. */
  runShell(index: number): Promise<string | null>;
}

export function parseButtonStep(rawStep: string): ParsedButtonStep {
  const trimmed = rawStep.trim();
  if (!trimmed) return {kind: 'empty'};
  const colon = trimmed.indexOf(':');
  if (colon >= 0) {
    const prefix = trimmed.slice(0, colon).trim();
    const rest = trimmed.slice(colon + 1).trim();
    const kind = UNARY_STEP_KINDS.find(name => name === prefix);
    if (kind) return {kind, value: rest, raw: trimmed};
    if (prefix === 'set') {
      const eq = rest.indexOf('=');
      const key = eq >= 0 ? rest.slice(0, eq).trim() : '';
      if (eq >= 0 && key) return {kind: 'set', key, value: rest.slice(eq + 1).trim(), raw: trimmed};
      return {kind: 'malformedSet', raw: trimmed};
    }
  }
  if (trimmed.startsWith('button.')) return {kind: 'nestedButton', raw: trimmed};
  return {kind: 'command', id: trimmed, raw: trimmed};
}

function mapped(raw: string, action: MappedButtonAction, command: string | null = null, privileged = false): StepMappingResult {
  return {mappable: true, raw, action, command, privileged};
}

function deferred(raw: string, reason: string): Extract<StepMappingResult, {mappable: false}> {
  return {mappable: false, raw, reason};
}

const commandDestinations: Readonly<Record<string, string>> = {
  sessions: 'the Sessions tile',
  composer: 'the composer controls',
  harness: 'the composer controls',
  surfaces: 'the Surfaces tile',
  peers: 'the Peers tile',
  projects: 'the Projects tile',
  tools: 'Configs → Tools & MCP',
  agents: 'the Live Agents tile',
  workflows: 'the Live Agents tile',
  sandbox: 'Settings',
  decisions: 'Settings',
};

function unmappableCommandReason(id: string): string {
  if (id === 'palette.toggle' || id === 'panel.catalog' || id === 'layout.arrange.toggle' ||
      id === 'tile.add' || id.startsWith('tile.arrange.') || id === 'focus.next' || id === 'focus.previous' ||
      id === 'activity.pins.open' || id === 'project.tabs.toggle' || id.startsWith('appearance.text.') ||
      id === 'appearance.export' || id.startsWith('help.') || id.startsWith('chat.pin.') ||
      id.startsWith('chat.load.')) {
    return `Command \`${id}\` uses an unsupported palette, dock or arrange action.`;
  }
  if (id.startsWith('session.goto.') || id.startsWith('panel.tab.')) {
    return `Command \`${id}\` jumps by position in the layout; buttons cannot target positions.`;
  }
  const group = id.substring(0, id.indexOf('.'));
  if (Object.hasOwn(commandDestinations, group)) {
    return `Command \`${id}\` is unavailable; use ${commandDestinations[group]} instead.`;
  }
  if (id === 'models.model' || id === 'models.sign-in') {
    return `Command \`${id}\` is unavailable; use Settings → Accounts instead.`;
  }
  return `Command \`${id}\` has no Electron equivalent.`;
}

const PROFILE_BAR_TAB = /^bar\.[a-z0-9-]+$/;

function mapTile(raw: string, rawTile: string, kind: 'openTile' | 'closeTile' | 'focusTile', command: string | null): StepMappingResult {
  // A profile button bar lives in the Buttons tile, so its tab id opens that tile.
  const tile = PROFILE_BAR_TAB.test(rawTile) ? 'buttons' : resolveTileId(rawTile);
  return tile
    ? mapped(raw, {kind, tile}, command)
    : deferred(raw, `Tile \`${rawTile}\` does not exist in Electron.`);
}

function mapTheme(raw: string, id: string, command: string): StepMappingResult {
  return isValidControlId(id)
    ? mapped(raw, {kind: 'theme', id}, command)
    : deferred(raw, `Invalid theme ID \`${id}\`.`);
}

function mapProfile(raw: string, slug: string, command: string): StepMappingResult {
  return isValidProfileSlug(slug)
    ? mapped(raw, {kind: 'profile', slug}, command)
    : deferred(raw, `Invalid profile slug \`${slug}\`.`);
}

function mapCommand(id: string, raw: string): StepMappingResult {
  switch (id) {
    case 'session.new': return mapped(raw, {kind: 'sessionNew'}, id);
    case 'session.interrupt': return mapped(raw, {kind: 'interruptSession'}, id);
    case 'composer.focus': return mapped(raw, {kind: 'focusComposer'}, id);
    case 'session.next': return mapped(raw, {kind: 'sessionStep', direction: 'next'}, id);
    case 'session.previous': return mapped(raw, {kind: 'sessionStep', direction: 'previous'}, id);
    case 'project.tab.next': return mapped(raw, {kind: 'projectStep', direction: 'next'}, id);
    case 'project.tab.previous': return mapped(raw, {kind: 'projectStep', direction: 'previous'}, id);
    case 'sidebar.search': return mapped(raw, {kind: 'sidebarSearch'}, id);
    case 'sidebar.pin': return mapped(raw, {kind: 'toggleSessionPin'}, id);
    case 'keymap.show': return mapped(raw, {kind: 'showKeymap'}, id);
    case 'panel.toggle': return mapped(raw, {kind: 'layoutCommand', command: 'sidebar.toggle'}, id);
    case 'profile.new':
    case 'profile.import':
    case 'profile.export':
    case 'profile.preview-chat-first':
      return deferred(raw, `Command \`${id}\` opens a profile flow; use the Profiles tile in Electron.`);
    case 'tile.close': return mapped(raw, {kind: 'closeActiveTile'}, id);
    case 'tile.maximize': return mapped(raw, {kind: 'maximizeActivePane'}, id);
    case 'layout.reset': return mapped(raw, {kind: 'resetLayout'}, id);
    case 'panel.agents': return mapped(raw, {kind: 'openTile', tile: 'agents'}, id);
    case 'appearance.open': return mapped(raw, {kind: 'openTile', tile: 'appearance'}, id);
    case 'profiles.open': return mapped(raw, {kind: 'openTile', tile: 'profiles'}, id);
    case 'sidebar.peers': return mapped(raw, {kind: 'openTile', tile: 'peers'}, id);
    case 'models.settings':
    case 'sidebar.tools': return mapped(raw, {kind: 'openPage', page: 'Configs'}, id);
    case 'updater.open':
    case 'updater.check':
      return mapped(raw, {kind: 'openTile', tile: 'screen.updates'}, id);
  }
  if (id === 'layout.lock.toggle' || isPaneShortcut(id)) return mapped(raw, {kind: 'layoutCommand', command: id}, id);
  if (id.startsWith('tab.')) return mapTile(raw, id.slice('tab.'.length), 'openTile', id);
  if (id.startsWith('panel.reveal.')) return mapTile(raw, id.slice('panel.reveal.'.length), 'openTile', id);
  if (id.startsWith('theme.')) return mapTheme(raw, id.slice('theme.'.length), id);
  if (id.startsWith('profile.')) {
    const rest = id.slice('profile.'.length);
    const slug = rest.startsWith('switch.') ? rest.slice('switch.'.length) : rest;
    return mapProfile(raw, slug, id);
  }
  return deferred(raw, unmappableCommandReason(id));
}

/** Maps one button step to a renderer action, or explains why Electron cannot run it. */
export function mapButtonStep(rawStep: string, index = 0): StepMappingResult {
  const parsed = parseButtonStep(rawStep);
  switch (parsed.kind) {
    case 'empty': return deferred(rawStep, 'Step is empty.');
    case 'malformedSet': return deferred(parsed.raw, 'Malformed `set:` step (expected `set: key=value`).');
    case 'nestedButton': return deferred(parsed.raw, 'Nested `button.*` references are not allowed.');
    case 'command': return mapCommand(parsed.id, parsed.raw);
    default:
      // The editor rejects missing prompt text; compiled empty prompts are no-ops.
      if (parsed.kind === 'prompt' && !parsed.value) return deferred(parsed.raw, 'Prompt step text is empty.');
      return mapAction(parsed, parsed.raw, index);
  }
}

/**
 * Maps one native compiler action to the renderer control that performs it. `index` is the
 * action's position in the native plan, so a shell step resolves to its retained command.
 */
export function mapButtonAction(action: ButtonAction, index = 0): StepMappingResult {
  return mapAction(action, action.kind === 'set' ? action.key : action.value, index);
}

function mapAction(action: ButtonAction, raw: string, index: number): StepMappingResult {
  const {kind, value} = action;
  switch (kind) {
    case 'set':
      if (!THEME_OVERRIDE_KEY_RE.test(action.key) || action.key.length > 160 || !value ||
          value.length > MAX_THEME_OVERRIDE_VALUE_BYTES || value.includes('\0')) {
        return deferred(raw, `Invalid theme override \`${action.key}\`.`);
      }
      return mapped(raw, {kind: 'themeOverride', key: action.key, value});
    case 'shell': return mapped(raw, value.trim() ? {kind, index} : {kind: 'noop'});
    case 'prompt': return mapped(raw, value.trim() ? {kind, text: value} : {kind: 'noop'}, null, true);
    case 'insert':
    case 'notify':
    case 'copy': return mapped(raw, {kind, text: value});
    case 'open': return mapTile(raw, value, 'openTile', `tab.${value}`);
    case 'close': return mapTile(raw, value, 'closeTile', null);
    case 'focus': return mapTile(raw, value, 'focusTile', null);
    case 'theme': return mapTheme(raw, value, `theme.${value}`);
    case 'profile': return mapProfile(raw, value, `profile.${value}`);
    case 'command': {
      const id = value.trim();
      return id ? mapCommand(id, raw) : deferred(raw, 'Command step is empty.');
    }
  }
}

function checkSteps(steps: readonly (string | ButtonAction)[], origin: ProfileOrigin, actions?: MappedButtonAction[]) {
  const unmappable: Extract<StepMappingResult, {mappable: false}>[] = [];
  let hasShell = false;
  steps.forEach((step, index) => {
    const result = typeof step === 'string' ? mapButtonStep(step, index) : mapButtonAction(step, index);
    if (!result.mappable) {
      unmappable.push(result);
    } else if (origin === 'imported' && result.command !== null && result.command !== IMPORTED_ALLOWED_COMMAND) {
      unmappable.push(deferred(result.raw, `Command \`${result.command}\` is not allowed for imported profiles.`));
    } else {
      actions?.push(result.action);
      if (result.action.kind === 'shell') hasShell = true;
    }
  });
  return {unmappable, hasShell};
}

/**
 * Preflights every action the native compiler returned. Imported profiles are rechecked
 * against the runtime's Diff-only command policy; any unsupported action stops the run
 * before the renderer or host performs a write.
 */
export function analyzePreparedButton(prepared: PreparedButton): PreparedButtonAnalysis {
  const actions: MappedButtonAction[] = [];
  const {unmappable, hasShell} = checkSteps(prepared.actions, prepared.origin, actions);
  if (hasShell && prepared.shellCwd === null) {
    return {runnable: false, actions, reason: 'The button run did not provide a safe shell folder.'};
  }
  if (unmappable.length > 0) {
    return {runnable: false, actions, reason: unmappable.map(step => `${step.raw}: ${step.reason}`).join(' ')};
  }
  return {
    runnable: true,
    actions,
    unmappable,
    // Imported code always needs review; local shell steps need it because they leave the app.
    needsConfirmation: prepared.origin === 'imported' || hasShell,
  };
}

/**
 * The editor and keymap report whether a button is known runnable before it is compiled.
 * Steps are checked against the local controls; Rhai is checked by the native compiler on run.
 */
export function buttonEligibility(
  button: Pick<ProfileButton, 'steps' | 'script' | 'file'>,
  origin: ProfileOrigin = 'local',
): ButtonEligibility {
  const imported = origin === 'imported';
  if (button.script !== null || button.file !== null) {
    const source = button.script !== null ? 'script' : `file ${button.file}`;
    const review = imported ? 'reviewed before it runs; ' : '';
    return {
      runnable: true, checkedOnRun: true,
      summary: `Rhai ${source} · ${review}the native compiler checks it on each run`,
      reasons: [],
    };
  }
  if (button.steps.length === 0) {
    return {runnable: false, checkedOnRun: false, summary: 'No steps or script', reasons: ['The button has no steps.']};
  }
  const {unmappable, hasShell} = checkSteps(button.steps, origin);
  const count = `${button.steps.length} step${button.steps.length === 1 ? '' : 's'}`;
  const confirmation = imported ? ' · asks before running' : hasShell
    ? ' · shell steps ask before running'
    : '';
  return {
    runnable: unmappable.length === 0,
    checkedOnRun: false,
    summary: unmappable.length === 0 ? `${count}${confirmation}` : `${count} · some steps cannot run here`,
    reasons: unmappable.map(step => step.reason),
  };
}

export async function executeMappedActions(actions: readonly MappedButtonAction[], host: RendererActionHost): Promise<void> {
  host.beginButtonRun();
  try {
    for (const action of actions) {
      switch (action.kind) {
        case 'prompt': await host.sendPrompt(action.text); break;
        case 'insert': host.insertDraft(action.text); break;
        case 'openTile': host.openTile(action.tile); break;
        case 'closeTile': host.closeTile(action.tile); break;
        case 'focusTile': host.focusTile(action.tile); break;
        case 'closeActiveTile': host.closeActiveTile(); break;
        case 'maximizeActivePane': host.maximizeActivePane(); break;
        case 'resetLayout': host.resetLayout(); break;
        case 'layoutCommand': host.runLayoutCommand(action.command); break;
        case 'sessionNew': host.newSession(); break;
        case 'sessionStep': host.stepSession(action.direction); break;
        case 'projectStep': host.stepProject(action.direction); break;
        case 'sidebarSearch': host.focusSidebarSearch(); break;
        case 'toggleSessionPin': await host.toggleSessionPin(); break;
        case 'showKeymap': host.showKeymap(); break;
        case 'openPage': host.openPage(action.page); break;
        case 'theme': await host.selectTheme(action.id); break;
        case 'themeOverride': await host.setThemeOverride(action.key, action.value); break;
        case 'profile': await host.switchProfile(action.slug); break;
        case 'notify': host.notify(action.text); break;
        case 'copy': await host.copyText(action.text); break;
        case 'interruptSession': await host.interruptSession(); break;
        case 'focusComposer': host.focusComposer(); break;
        case 'shell': {
          const output = await host.runShell(action.index);
          if (output) host.notify(output);
          break;
        }
        case 'noop': break;
      }
    }
  } finally {
    host.endButtonRun();
  }
}

export type ButtonShortcut = {
  readonly keys: KeyChord;
  readonly value: ProfileButton;
  readonly eligibility: ButtonEligibility;
};

/**
 * Binds button shortcuts: built-ins win, the first button wins a
 * duplicate, and every skipped shortcut gets a notice.
 */
export function buttonShortcuts(
  buttons: readonly ProfileButton[],
  platform = '',
  origin: ProfileOrigin = 'local',
): {bindings: ButtonShortcut[]; notices: string[]} {
  const bindings: ButtonShortcut[] = [];
  const notices: string[] = [];
  for (const button of buttons) {
    if (!button.keys) continue;
    const keys = parseShortcut(button.keys);
    if (!keys) {
      notices.push(`Button \`${button.id}\`: ${button.keys} is not a valid shortcut`);
      continue;
    }
    const builtin = builtinShortcutFor(keys, platform);
    const earlier = bindings.find(binding => sameShortcut(binding.keys, keys, platform));
    if (builtin || earlier) {
      notices.push(`Button \`${button.id}\`: ${button.keys} is already ${builtin ? builtin.label : `Button: ${earlier!.value.label}`}`);
      continue;
    }
    const eligibility = buttonEligibility(button, origin);
    if (!eligibility.runnable) {
      notices.push(`Button \`${button.id}\`: ${eligibility.reasons[0] ?? 'it cannot run here'}`);
    }
    bindings.push({keys, value: button, eligibility});
  }
  return {bindings, notices};
}
