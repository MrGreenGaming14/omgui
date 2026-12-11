import {
  isValidControlId, isValidProfileSlug, type ButtonAction, type PreparedButton, type ProfileButton, type ProfileOrigin,
} from '../shared/profiles';
import {builtinShortcutFor, parseShortcut, sameShortcut, type KeyChord, type LayoutShortcutId} from './keymap';
import {resolveTileId, type Tile} from './tiling/model';

// The step grammar of `omgui-ui-profiles::script::steps`: `<kind>: <text>`, `set: key=value`
// or a palette command ID.
type UnaryStepKind = 'prompt' | 'insert' | 'shell' | 'open' | 'close' | 'focus' | 'theme' | 'profile' | 'notify' | 'copy';
const UNARY_STEP_KINDS: Readonly<Record<string, UnaryStepKind>> = {
  prompt: 'prompt', insert: 'insert', shell: 'shell', open: 'open', close: 'close',
  focus: 'focus', theme: 'theme', profile: 'profile', notify: 'notify', copy: 'copy',
};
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
    const kind = Object.hasOwn(UNARY_STEP_KINDS, prefix) ? UNARY_STEP_KINDS[prefix] : undefined;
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

function deferred(raw: string, reason: string): StepMappingResult {
  return {mappable: false, raw, reason};
}

function unmappableCommandReason(id: string): string {
  if (id === 'palette.toggle' || id === 'panel.catalog' || id === 'layout.arrange.toggle' ||
      id === 'tile.add' || id.startsWith('tile.arrange.') || id === 'focus.next' || id === 'focus.previous' ||
      id === 'activity.pins.open' || id === 'project.tabs.toggle' || id.startsWith('appearance.text.') ||
      id === 'appearance.export' || id.startsWith('help.') || id.startsWith('chat.pin.') ||
      id.startsWith('chat.load.')) {
    return `Command \`${id}\` belongs to the Rust app's palette, dock or arrange mode, which Electron does not have.`;
  }
  if (id.startsWith('session.goto.') || id.startsWith('panel.tab.')) {
    return `Command \`${id}\` jumps by position in the Rust layout; Electron does not expose that position to buttons.`;
  }
  if (id === 'profile.new' || id === 'profile.import' || id === 'profile.export' || id === 'profile.preview-chat-first') {
    return `Command \`${id}\` opens a profile flow; use the Profiles tile in Electron.`;
  }
  if (id.startsWith('sessions.')) {
    return `Command \`${id}\` is a Rust session screen action; use the Sessions tile in Electron.`;
  }
  if (id.startsWith('composer.') || id.startsWith('harness.')) {
    return `Command \`${id}\` changes the Rust composer; use Electron's composer controls instead.`;
  }
  if (id.startsWith('surfaces.')) {
    return `Command \`${id}\` opens a specific Rust surface; use the Surfaces tile in Electron.`;
  }
  if (id.startsWith('peers.')) {
    return `Command \`${id}\` controls the Rust Peers screen; use the Peers tile in Electron.`;
  }
  if (id.startsWith('projects.')) {
    return `Command \`${id}\` opens the Rust Projects screen; use the Projects tile in Electron.`;
  }
  if (id.startsWith('tools.')) {
    return `Command \`${id}\` opens a Rust tools screen; use Configs → Tools & MCP in Electron.`;
  }
  if (id.startsWith('agents.') || id.startsWith('workflows.')) {
    return `Command \`${id}\` opens a Rust agents screen; use the Live Agents tile in Electron.`;
  }
  if (id.startsWith('sandbox.') || id.startsWith('decisions.')) {
    return `Command \`${id}\` opens a Rust settings screen; use Electron's settings instead.`;
  }
  if (id === 'models.model' || id === 'models.sign-in') {
    return `Command \`${id}\` manages Rust model accounts; use Settings → Accounts in Electron.`;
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
    case 'layout.lock.toggle':
    case 'tile.split.left':
    case 'tile.split.right':
    case 'tile.split.up':
    case 'tile.split.down':
    case 'tile.focus.left':
    case 'tile.focus.right':
    case 'tile.focus.up':
    case 'tile.focus.down':
      return mapped(raw, {kind: 'layoutCommand', command: id}, id);
    case 'tile.close': return mapped(raw, {kind: 'closeActiveTile'}, id);
    case 'tile.maximize': return mapped(raw, {kind: 'maximizeActivePane'}, id);
    case 'layout.reset': return mapped(raw, {kind: 'resetLayout'}, id);
    case 'panel.agents': return mapped(raw, {kind: 'openTile', tile: 'agents'}, id);
    case 'appearance.open': return mapped(raw, {kind: 'openTile', tile: 'appearance'}, id);
    case 'profiles.open': return mapped(raw, {kind: 'openTile', tile: 'profiles'}, id);
    case 'sidebar.peers': return mapped(raw, {kind: 'openTile', tile: 'peers'}, id);
    case 'sidebar.tools': return mapped(raw, {kind: 'openPage', page: 'Configs'}, id);
    case 'updater.open':
    case 'updater.check':
      return mapped(raw, {kind: 'openTile', tile: 'screen.updates'}, id);
    case 'models.settings': return mapped(raw, {kind: 'openPage', page: 'Configs'}, id);
  }
  if (id.startsWith('tab.')) return mapTile(raw, id.slice('tab.'.length), 'openTile', id);
  if (id.startsWith('panel.reveal.')) return mapTile(raw, id.slice('panel.reveal.'.length), 'openTile', id);
  if (id.startsWith('theme.')) {
    const theme = id.slice('theme.'.length);
    return isValidControlId(theme) ? mapped(raw, {kind: 'theme', id: theme}, id) : deferred(raw, `Invalid theme ID \`${theme}\`.`);
  }
  if (id.startsWith('profile.') && !['profile.new', 'profile.import', 'profile.export', 'profile.preview-chat-first'].includes(id)) {
    const rest = id.slice('profile.'.length);
    const slug = rest.startsWith('switch.') ? rest.slice('switch.'.length) : rest;
    return isValidProfileSlug(slug) ? mapped(raw, {kind: 'profile', slug}, id) : deferred(raw, `Invalid profile slug \`${slug}\`.`);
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
    case 'shell':
      // The Rust runtime accepts an empty shell command as a no-op.
      return mapped(parsed.raw, parsed.value ? {kind: 'shell', index} : {kind: 'noop'});
    case 'prompt':
      return parsed.value
        ? mapped(parsed.raw, {kind: 'prompt', text: parsed.value}, null, true)
        : deferred(parsed.raw, 'Prompt step text is empty.');
    case 'insert': return mapped(parsed.raw, {kind: 'insert', text: parsed.value});
    case 'open': return mapTile(parsed.raw, parsed.value, 'openTile', `tab.${parsed.value}`);
    case 'close': return mapTile(parsed.raw, parsed.value, 'closeTile', null);
    case 'focus': return mapTile(parsed.raw, parsed.value, 'focusTile', null);
    case 'theme':
      return isValidControlId(parsed.value)
        ? mapped(parsed.raw, {kind: 'theme', id: parsed.value}, `theme.${parsed.value}`)
        : deferred(parsed.raw, `Invalid theme ID \`${parsed.value}\`.`);
    case 'profile':
      return isValidProfileSlug(parsed.value)
        ? mapped(parsed.raw, {kind: 'profile', slug: parsed.value}, `profile.${parsed.value}`)
        : deferred(parsed.raw, `Invalid profile slug \`${parsed.value}\`.`);
    case 'set':
      if (!THEME_OVERRIDE_KEY_RE.test(parsed.key) || parsed.key.length > 160 || !parsed.value ||
          parsed.value.length > MAX_THEME_OVERRIDE_VALUE_BYTES || parsed.value.includes('\0')) {
        return deferred(parsed.raw, `Invalid theme override \`${parsed.key}\`.`);
      }
      return mapped(parsed.raw, {kind: 'themeOverride', key: parsed.key, value: parsed.value});
    case 'notify': return mapped(parsed.raw, {kind: 'notify', text: parsed.value});
    case 'copy': return mapped(parsed.raw, {kind: 'copy', text: parsed.value});
    case 'command': return mapCommand(parsed.id, parsed.raw);
  }
}

/**
 * Maps one native compiler action to the renderer control that performs it. `index` is the
 * action's position in the native plan, so a shell step resolves to its retained command.
 */
export function mapButtonAction(action: ButtonAction, index = 0): StepMappingResult {
  if (action.kind === 'set') {
    if (!THEME_OVERRIDE_KEY_RE.test(action.key) || action.key.length > 160 || !action.value ||
        action.value.length > MAX_THEME_OVERRIDE_VALUE_BYTES || action.value.includes('\0')) {
      return deferred(action.key, `Invalid theme override \`${action.key}\`.`);
    }
    return mapped(action.key, {kind: 'themeOverride', key: action.key, value: action.value});
  }
  switch (action.kind) {
    case 'shell':
      // The Rust runtime accepts an empty shell command as a no-op.
      return mapped(action.value, action.value.trim() ? {kind: 'shell', index} : {kind: 'noop'});
    case 'prompt':
      // The Rust runtime treats an empty prompt as a no-op.
      return mapped(action.value, action.value.trim() ? {kind: 'prompt', text: action.value} : {kind: 'noop'}, null, true);
    case 'insert': return mapped(action.value, {kind: 'insert', text: action.value});
    case 'open': return mapTile(action.value, action.value, 'openTile', `tab.${action.value}`);
    case 'close': return mapTile(action.value, action.value, 'closeTile', null);
    case 'focus': return mapTile(action.value, action.value, 'focusTile', null);
    case 'theme':
      return isValidControlId(action.value)
        ? mapped(action.value, {kind: 'theme', id: action.value}, `theme.${action.value}`)
        : deferred(action.value, `Invalid theme ID \`${action.value}\`.`);
    case 'profile':
      return isValidProfileSlug(action.value)
        ? mapped(action.value, {kind: 'profile', slug: action.value}, `profile.${action.value}`)
        : deferred(action.value, `Invalid profile slug \`${action.value}\`.`);
    case 'notify': return mapped(action.value, {kind: 'notify', text: action.value});
    case 'copy': return mapped(action.value, {kind: 'copy', text: action.value});
    case 'command':
      return action.value.trim()
        ? mapCommand(action.value.trim(), action.value)
        : deferred(action.value, 'Command step is empty.');
  }
}

/**
 * Preflights every action the native compiler returned. Imported profiles are rechecked
 * against the runtime's Diff-only command policy; any unsupported action stops the run
 * before the renderer or host performs a write.
 */
export function analyzePreparedButton(prepared: PreparedButton): PreparedButtonAnalysis {
  const imported = prepared.origin === 'imported';
  const mappedSteps = prepared.actions.map((action, index) => {
    const result = mapButtonAction(action, index);
    return imported && result.mappable && result.command !== null && result.command !== IMPORTED_ALLOWED_COMMAND
      ? deferred(result.raw, `Command \`${result.command}\` is not allowed for imported profiles.`)
      : result;
  });
  const unmappable = mappedSteps.filter(
    (step): step is Extract<StepMappingResult, {mappable: false}> => !step.mappable,
  );
  const actions = mappedSteps.flatMap(step => step.mappable ? [step.action] : []);
  const hasShell = actions.some(action => action.kind === 'shell');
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
    needsConfirmation: imported || hasShell,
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
  if (button.script !== null) {
    return {
      runnable: true, checkedOnRun: true,
      summary: origin === 'imported'
        ? 'Rhai script · reviewed before it runs; the native compiler checks it on each run'
        : 'Rhai script · the native compiler checks it on each run',
      reasons: [],
    };
  }
  if (button.file !== null) {
    return {
      runnable: true, checkedOnRun: true,
      summary: origin === 'imported'
        ? `Rhai file ${button.file} · reviewed before it runs; the native compiler checks it on each run`
        : `Rhai file ${button.file} · the native compiler checks it on each run`,
      reasons: [],
    };
  }
  if (button.steps.length === 0) {
    return {runnable: false, checkedOnRun: false, summary: 'No steps or script', reasons: ['The button has no steps.']};
  }
  const imported = origin === 'imported';
  const mappedSteps = button.steps.map(step => {
    const result = mapButtonStep(step);
    return imported && result.mappable && result.command !== null && result.command !== IMPORTED_ALLOWED_COMMAND
      ? deferred(result.raw, `Command \`${result.command}\` is not allowed for imported profiles.`)
      : result;
  });
  const unmappable = mappedSteps.filter(
    (step): step is Extract<StepMappingResult, {mappable: false}> => !step.mappable,
  );
  const count = `${button.steps.length} step${button.steps.length === 1 ? '' : 's'}`;
  const confirmation = imported ? ' · asks before running' : mappedSteps.some(step => step.mappable && step.action.kind === 'shell')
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
 * Binds button shortcuts like the Rust keymap: built-ins win, the first button wins a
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
