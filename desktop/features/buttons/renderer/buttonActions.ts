import {
  importedPolicyViolation, isShellStep,
  isValidControlId, isValidProfileSlug, type ButtonAction, type PreparedButton, type ProfileButton, type ProfileOrigin,
} from '../../profiles/shared/profiles';
import {builtinShortcutFor, isPaneShortcut, parseShortcut, sameShortcut, type KeyChord, type LayoutShortcutId} from '../../../ui/keymap';
import {resolveTileId, type Tile} from '../../tiling/shared/layout';
import type {NavigationCommand} from '../../sessions/renderer/sessionNavigation';
import type {SessionActionResult} from '../../chat/renderer/sessionOperations';

const UNARY_STEP_KINDS = [
  'prompt', 'insert', 'shell', 'open', 'close', 'focus', 'theme', 'profile', 'notify', 'copy',
] as const satisfies readonly Exclude<ButtonAction['kind'], 'command' | 'set'>[];
const THEME_OVERRIDE_KEY_RE = /^[a-z][a-z0-9_]*(?:\.[a-z0-9_]+)+$/;
const MAX_THEME_OVERRIDE_VALUE_BYTES = 4096;

type Effect = (host: RendererActionHost) => void | Promise<void | SessionActionResult>;
type Step = {run: Effect; shell: boolean} | {reason: string};
const emptyStep: Step = {run: () => {}, shell: false};

export interface ButtonEligibility {
  runnable: boolean;
  checkedOnRun: boolean;
  summary: string;
  reasons: string[];
}

export type PreparedButtonAnalysis =
  | {runnable: false; reason: string}
  | {runnable: true; actions: Effect[]; needsConfirmation: boolean};

export interface RendererActionHost {
  openTile(tile: Tile): void;
  closeTile(tile: Tile): void;
  focusTile(tile: Tile): void;
  closeActiveTile(): void;
  maximizeActivePane(): void;
  resetLayout(): void;
  runLayoutCommand(command: LayoutShortcutId): void;
  navigate(command: NavigationCommand): void;
  focusSidebarSearch(): void;
  toggleSessionPin(): Promise<SessionActionResult>;
  showKeymap(): void;
  openPage(page: 'Configs'): void;
  insertDraft(text: string): void;
  sendPrompt(text: string): Promise<SessionActionResult>;
  selectTheme(id: string): Promise<void>;
  setThemeOverride(key: string, value: string): Promise<void>;
  switchProfile(slug: string): Promise<void>;
  notify(text: string): void;
  copyText(text: string): Promise<void>;
  interruptSession(): Promise<SessionActionResult>;
  focusComposer(): void;
  runShell(index: number): Promise<string | null>;
}

export function parseButtonStep(rawStep: string): ButtonAction | string {
  const trimmed = rawStep.trim();
  if (!trimmed) return 'Step is empty.';
  const colon = trimmed.indexOf(':');
  if (colon >= 0) {
    const prefix = trimmed.slice(0, colon).trim();
    const rest = trimmed.slice(colon + 1).trim();
    const kind = UNARY_STEP_KINDS.find(name => name === prefix);
    if (kind) return {kind, value: rest};
    if (prefix === 'set') {
      const eq = rest.indexOf('=');
      const key = eq >= 0 ? rest.slice(0, eq).trim() : '';
      if (eq >= 0 && key) return {kind: 'set', key, value: rest.slice(eq + 1).trim()};
      return 'Malformed `set:` step (expected `set: key=value`).';
    }
  }
  if (trimmed.startsWith('button.')) return 'Nested `button.*` references are not allowed.';
  return {kind: 'command', value: trimmed};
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

function mapTile(rawTile: string, method: 'openTile' | 'closeTile' | 'focusTile'): Effect | string {
  const tile = PROFILE_BAR_TAB.test(rawTile) ? 'buttons' : resolveTileId(rawTile);
  return tile ? host => host[method](tile) : `Tile \`${rawTile}\` does not exist in Electron.`;
}

function mapTheme(id: string): Effect | string {
  return isValidControlId(id) ? host => host.selectTheme(id) : `Invalid theme ID \`${id}\`.`;
}

function mapProfile(slug: string): Effect | string {
  return isValidProfileSlug(slug) ? host => host.switchProfile(slug) : `Invalid profile slug \`${slug}\`.`;
}

function mapCommand(id: string): Effect | string {
  switch (id) {
    case 'session.new':
    case 'session.next':
    case 'session.previous': return host => host.navigate(id);
    case 'session.interrupt': return host => host.interruptSession();
    case 'composer.focus': return host => host.focusComposer();
    case 'project.tab.next': return host => host.navigate('project.next');
    case 'project.tab.previous': return host => host.navigate('project.previous');
    case 'sidebar.search': return host => host.focusSidebarSearch();
    case 'sidebar.pin': return host => host.toggleSessionPin();
    case 'keymap.show': return host => host.showKeymap();
    case 'panel.toggle': return host => host.runLayoutCommand('sidebar.toggle');
    case 'profile.new':
    case 'profile.import':
    case 'profile.export':
    case 'profile.preview-chat-first':
      return `Command \`${id}\` opens a profile flow; use the Profiles tile in Electron.`;
    case 'tile.close': return host => host.closeActiveTile();
    case 'tile.maximize': return host => host.maximizeActivePane();
    case 'layout.reset': return host => host.resetLayout();
    case 'panel.agents': return host => host.openTile('agents');
    case 'appearance.open': return host => host.openTile('appearance');
    case 'profiles.open': return host => host.openTile('profiles');
    case 'sidebar.peers': return host => host.openTile('peers');
    case 'models.settings':
    case 'sidebar.tools': return host => host.openPage('Configs');
    case 'updater.open':
    case 'updater.check':
      return host => host.openTile('screen.updates');
  }
  if (id === 'layout.lock.toggle' || isPaneShortcut(id)) return host => host.runLayoutCommand(id);
  if (id.startsWith('tab.')) return mapTile(id.slice('tab.'.length), 'openTile');
  if (id.startsWith('panel.reveal.')) return mapTile(id.slice('panel.reveal.'.length), 'openTile');
  if (id.startsWith('theme.')) return mapTheme(id.slice('theme.'.length));
  if (id.startsWith('profile.')) {
    const rest = id.slice('profile.'.length);
    const slug = rest.startsWith('switch.') ? rest.slice('switch.'.length) : rest;
    return mapProfile(slug);
  }
  return id ? unmappableCommandReason(id) : 'Command step is empty.';
}

function mapAction(action: ButtonAction, index: number): Effect | string {
  const {kind, value} = action;
  switch (kind) {
    case 'set':
      if (!THEME_OVERRIDE_KEY_RE.test(action.key) || action.key.length > 160 || !value ||
          value.length > MAX_THEME_OVERRIDE_VALUE_BYTES || value.includes('\0')) {
        return `Invalid theme override \`${action.key}\`.`;
      }
      return host => host.setThemeOverride(action.key, value);
    case 'shell':
      return async host => {
        const output = await host.runShell(index);
        if (output) host.notify(output);
      };
    case 'prompt': return host => host.sendPrompt(value);
    case 'insert': return host => host.insertDraft(value);
    case 'notify': return host => host.notify(value);
    case 'copy': return host => host.copyText(value);
    case 'open': return mapTile(value, 'openTile');
    case 'close': return mapTile(value, 'closeTile');
    case 'focus': return mapTile(value, 'focusTile');
    case 'theme': return mapTheme(value);
    case 'profile': return mapProfile(value);
    case 'command': return mapCommand(value.trim());
  }
}

export function mapButtonStep(step: string | ButtonAction, index: number, origin: ProfileOrigin): Step {
  const action = typeof step === 'string' ? parseButtonStep(step) : step;
  if (typeof action === 'string') return {reason: action};
  if (action.kind === 'prompt' && !action.value.trim()) {
    return typeof step === 'string' ? {reason: 'Prompt step text is empty.'} : emptyStep;
  }
  const shell = isShellStep(action);
  if (action.kind === 'shell' && !shell) return emptyStep;
  const run = mapAction(action, index);
  if (typeof run === 'string') return {reason: run};
  const reason = origin === 'imported' && importedPolicyViolation(action);
  return reason ? {reason} : {run, shell};
}

function checkSteps(steps: readonly (string | ButtonAction)[], origin: ProfileOrigin, actions?: Effect[]) {
  const reasons: string[] = [];
  let hasShell = false;
  steps.forEach((step, index) => {
    const result = mapButtonStep(step, index, origin);
    if ('reason' in result) {
      if (typeof step === 'string') reasons.push(result.reason);
      else reasons.push(`${step.kind === 'set' ? step.key : step.value}: ${result.reason}`);
    } else {
      actions?.push(result.run);
      if (result.shell) hasShell = true;
    }
  });
  return {reasons, hasShell};
}

export function analyzePreparedButton(prepared: PreparedButton): PreparedButtonAnalysis {
  const actions: Effect[] = [];
  const {reasons, hasShell} = checkSteps(prepared.actions, prepared.origin, actions);
  if (hasShell && prepared.shellCwd === null) {
    return {runnable: false, reason: 'The button run did not provide a safe shell folder.'};
  }
  if (reasons.length > 0) {
    return {runnable: false, reason: reasons.join(' ')};
  }
  return {
    runnable: true,
    actions,
    needsConfirmation: prepared.origin === 'imported' || hasShell,
  };
}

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
  const {reasons, hasShell} = checkSteps(button.steps, origin);
  const count = `${button.steps.length} step${button.steps.length === 1 ? '' : 's'}`;
  const confirmation = imported ? ' · asks before running' : hasShell
    ? ' · shell steps ask before running'
    : '';
  return {
    runnable: reasons.length === 0,
    checkedOnRun: false,
    summary: reasons.length === 0 ? `${count}${confirmation}` : `${count} · some steps cannot run here`,
    reasons,
  };
}

export async function executeMappedActions(actions: readonly Effect[], host: RendererActionHost): Promise<void> {
  for (const action of actions) {
    const pending = action(host);
    if (pending && typeof pending.then === 'function') {
      const result = await pending;
      if (typeof result === 'string') throw new Error(result);
    }
  }
}

export type ButtonShortcut = {
  readonly keys: KeyChord;
  readonly value: ProfileButton;
  readonly eligibility: ButtonEligibility;
};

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
