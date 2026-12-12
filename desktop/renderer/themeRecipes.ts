import type {ThemeSnapshot} from '../shared/theme';

// Map the Rust widget parts onto stable Astryx targets and the app's native DOM controls.
// These selectors are app code, never data supplied by a theme.
const select = ':is(:checked, [aria-selected="true"], [aria-pressed="true"], [data-checked="checked"], [data-selected="selected"])';
const disable = ':is(:disabled, [aria-disabled="true"], [disabled], [data-disabled="disabled"], :has(> :is(input, textarea, button):disabled))';
const button = ':focus-visible';
const entry = ':focus-within';
const rowSelected = `:is(${select}, .session-entry[data-active="true"])`;
const normalButton = '.astryx-button:not(.new-session, .session-row, [data-omgui-recipe])';

interface RecipeTarget {
  part: string;
  selector?: string;
  focus?: string;
  selection?: string;
  mode?: 'rail' | 'scroll-scroller' | 'scroll-rail' | 'slider-rail' | 'check';
  cut?: boolean;
}

const targets: RecipeTarget[] = [
  {part: 'button.primary', selector: `:is(${normalButton})[data-variant="primary"]`, focus: button},
  {part: 'button.accent', focus: button},
  {part: 'button.new_session', selector: '.new-session', focus: button, cut: true},
  {part: 'button.danger', selector: `:is(${normalButton})[data-variant="destructive"]`, focus: button},
  {part: 'button.secondary', selector: `:is(${normalButton})[data-variant="secondary"]`, focus: button},
  {part: 'button.ghost', selector: `:is(${normalButton}):is([data-variant="ghost"], [data-variant="tertiary"]):not(.transcript-activity-trigger), .tile-icon, .astryx-selector.session-control-trigger`,
    focus: `:is(${button}, .session-control-trigger:has(> :focus-visible, > [aria-expanded="true"]))`},
  {part: 'button.row', selector: '.session-entry, .astryx-selector-option-row, .astryx-dropdown-menu-item',
    focus: `:is(${button}, .session-entry:has(> .session-row:focus-visible))`, selection: rowSelected},
  {part: 'button.activity', focus: button, selection: select},
  {part: 'button.tab', selector: '.astryx-tab, .astryx-segmented-control-item', focus: button, selection: select},
  {part: 'button.flat', selector: '.transcript-activity-trigger', focus: button},
  {part: 'tile.tab', selector: '.tile-tab', focus: button, selection: select, cut: true},
  {part: 'sidebar.list', selector: '.sidebar-list', mode: 'rail'},
  {part: 'container.ground', selector: '.tile-viewport, .detached-tile-body'},
  {part: 'container.side', selector: '.tile-bar, .detached-tile-header, .session-sidebar'},
  {part: 'container.activity'},
  {part: 'container.card', selector: '.astryx-card:not([data-omgui-recipe])'},
  {part: 'container.attention'},
  {part: 'container.raised', selector: '.astryx-chat-message-bubble[data-sender="user"], .user-bubble'},
  {part: 'container.composer', selector: '.astryx-chat-composer > :has(.composer-keyword-field, .astryx-chat-composer-input, textarea):not(.astryx-chat-composer-drawer)'},
  {part: 'container.warning', selector: '.astryx-banner[data-status="warning"], .harness-warning'},
  {part: 'container.popup', selector: '.tile-popover, .astryx-popover:not(.astryx-tooltip), .astryx-dialog[data-variant="standard"], .astryx-trigger-menu'},
  {part: 'container.tooltip', selector: '.astryx-tooltip'},
  {part: 'container.well', selector: '.astryx-code-block, .astryx-codeeditor, .terminal-output, .project-patch, pre.preferences-code'},
  {part: 'container.error', selector: '.action-error, .transcript-error, .preferences-error, .tile-error, .astryx-banner[data-status="error"]'},
  {part: 'container.badge', selector: '.astryx-badge:not(.updates-count)'},
  {part: 'container.scrim', selector: '.astryx-overlay-scrim'},
  {part: 'input.field', selector: '.astryx-text-input, .session-search, .preferences-fields input:not([type="checkbox"])', focus: entry},
  {part: 'input.bare', selector: '.astryx-command-palette-input, .astryx-selector-search .astryx-text-input', focus: entry},
  {part: 'editor.field', selector: '.astryx-text-area-control, textarea:not(.composer-input, .astryx-text-area-control, .astryx-text-area textarea)', focus: entry},
  {part: 'editor.bare', selector: '.composer-keyword-field, .astryx-chat-composer-input:not(:has(.composer-keyword-field))', focus: entry},
  {part: 'pick.field', selector: '.astryx-selector:not(.session-control-trigger), .preferences-fields select', focus: ':is(:focus-within, :has([aria-expanded="true"]))'},
  {part: 'check.box', selector: '.astryx-checkbox-indicator, .preferences-fields input[type="checkbox"]', focus: ':is(:focus-visible, .astryx-checkbox-input:focus-within .astryx-checkbox-indicator)', selection: `:is(${select}, [data-checked="indeterminate"])`, mode: 'check'},
  {part: 'slider.rail', selector: '.astryx-slider-track', mode: 'slider-rail'},
  {part: 'slider.handle', selector: '.astryx-slider-thumb', focus: button},
  {part: 'scrollbar.scroller', selector: ':is(.chat-layout, .tile-tabs, .sidebar-list, .terminal-output, .preferences-fields textarea, .astryx-stack)', mode: 'scroll-scroller'},
  {part: 'scrollbar.rail', selector: ':is(.chat-layout, .tile-tabs, .sidebar-list, .terminal-output, .preferences-fields textarea, .astryx-stack)', mode: 'scroll-rail'},
  {part: 'progress.track', selector: '.astryx-progress-bar:not([data-omgui-meter]) .astryx-progress-bar-track'},
  {part: 'progress.fill', selector: '.astryx-progress-bar:not([data-omgui-meter]) .astryx-progress-bar-fill'},
  {part: 'meter.track', selector: '.astryx-progress-bar[data-omgui-meter] .astryx-progress-bar-track'},
  {part: 'meter.fill', selector: '.astryx-progress-bar[data-omgui-meter] .astryx-progress-bar-fill:not([data-variant="warning"], [data-variant="error"])'},
  {part: 'meter.warn', selector: '.astryx-progress-bar[data-omgui-meter] .astryx-progress-bar-fill[data-variant="warning"]'},
  {part: 'meter.danger', selector: '.astryx-progress-bar[data-omgui-meter] .astryx-progress-bar-fill[data-variant="error"]'},
];

const selectedBit = 1, hoverBit = 2, pressedBit = 4, focusBit = 8, disabledBit = 16;
const colorFields = ['bg', 'fg', 'border', 'shadow', 'rail.color'] as const;
const lengthFields = ['border_width', 'shadow_x', 'shadow_y', 'shadow_blur', 'padding_x', 'padding_y',
  'cut.top_left', 'cut.top_right', 'cut.bottom_right', 'cut.bottom_left', 'rail.width', 'rail.gap', 'radius'] as const;
type Field = typeof colorFields[number] | typeof lengthFields[number];
type Style = Partial<Record<Field, string>>;
export type Declarations = Record<string, string>;

export const hex = (value: string | undefined) => typeof value === 'string' && /^#(?:[\da-f]{6}|[\da-f]{8})$/i.test(value) ? value : undefined;
export function number(value: string | undefined, min: number, max: number) {
  if (typeof value !== 'string' || value.length > 32 || !/^-?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(value)) return;
  const n = Number(value);
  if (n >= min && n <= max) return n;
}
export function length(value: string | undefined, min = 0, max = 16384) {
  const n = number(value, min, max);
  return n === undefined ? undefined : `${n}px`;
}

function readFace(raw: Record<string, string>): Style {
  const style: Style = {};
  for (const field of colorFields) {
    const value = hex(raw[field]);
    if (value !== undefined) style[field] = value;
  }
  for (const field of lengthFields) {
    const value = length(raw[field], field === 'shadow_x' || field === 'shadow_y' ? -4096 : 0);
    if (value !== undefined) style[field] = value;
  }
  return style;
}

function face(style: Style, cuttable = false): Declarations {
  const result: Declarations = {};
  if (style.bg) result['background-color'] = style.bg;
  if (style.fg) {
    result.color = style.fg;
    result['--color-text-primary'] = style.fg;
    result['--color-icon-primary'] = style.fg;
  }
  if (style.radius) result['border-radius'] = style.radius;
  if (style.border) {
    result['border-color'] = style.border;
    result['border-style'] = 'solid';
    result['border-width'] = style.border_width ?? '1px';
  }
  if (style.shadow) result['box-shadow'] = `${style.shadow_x ?? '0px'} ${style.shadow_y ?? '0px'} ${style.shadow_blur ?? '0px'} ${style.shadow}`;
  if (style.padding_x) result['padding-inline'] = style.padding_x;
  if (style.padding_y) result['padding-block'] = style.padding_y;
  if (cuttable && cuts.some(key => style[key] && style[key] !== '0px')) {
    const [tl, tr, br, bl] = cuts.map(key => `min(${style[key] ?? '0px'}, 50%)`);
    const fromEnd = (cut: string) => `calc(100% - ${cut})`;
    result['--omgui-cut-shape'] = `polygon(${tl} 0, ${fromEnd(tr)} 0, 100% ${tr}, 100% ${fromEnd(br)}, ${fromEnd(br)} 100%, ${bl} 100%, 0 ${fromEnd(bl)}, 0 ${tl})`;
    result['--omgui-cut-content'] = '""';
    result['--omgui-cut-bg'] = style.bg ?? 'transparent';
    if (style.border) {
      result['--omgui-cut-border'] = style.border;
      result['--omgui-cut-width'] = style.border_width ?? '1px';
    }
    result['background-color'] = 'transparent';
    result['border-color'] = 'transparent';
    result['border-radius'] = '0px';
    result['background-image'] = 'none';
  }
  return result;
}
const cuts = ['cut.top_left', 'cut.top_right', 'cut.bottom_right', 'cut.bottom_left'] as const;

// Each enabled mask has an exact selector. Disabled masks deliberately don't
// constrain hover, press or focus: native controls can retain all three.
function cases(target: RecipeTarget, states: number[]) {
  const groups = new Map<number, string[]>();
  if (!target.focus || states.every(index => index === states[0])) {
    groups.set(states[0], []);
    return groups;
  }
  const selection = target.selection ?? (target.part.startsWith('button.') ? select : undefined);
  for (let mask = 0; mask <= (disabledBit | selectedBit); mask++) {
    if (!selection && (mask & selectedBit)) continue;
    const condition = (bit: number, test: string) => mask & bit ? test : `:not(${test})`;
    let suffix = selection ? condition(selectedBit, selection) : '';
    suffix += condition(disabledBit, disable);
    if (!(mask & disabledBit)) {
      suffix += condition(hoverBit, ':hover') + condition(pressedBit, ':active') + condition(focusBit, target.focus);
    }
    const index = states[mask];
    const group = groups.get(index);
    if (group) group.push(suffix);
    else groups.set(index, [suffix]);
  }
  return groups;
}

// Keep elevated surfaces denser than chrome, especially over scrolling text.
const glassTint: Record<string, number> = {
  'container.side': 44, 'container.activity': 44, 'container.card': 58,
  'container.raised': 62, 'container.composer': 64, 'container.well': 68,
  'container.popup': 82, 'container.tooltip': 92,
  'input.field': 65, 'editor.field': 65, 'pick.field': 65,
};

export function paintRecipes(recipes: ThemeSnapshot['recipes'], scope: string, {hasGround, glass}: {hasGround: boolean; glass: boolean},
  add: (selector: string, paint: Declarations) => void) {
  for (const target of targets) {
    const recipe = recipes[target.part];
    if (!recipe) continue;
    const selector = `${scope} :is(${target.selector ? `${target.selector}, ` : ''}[data-omgui-recipe="${target.part}"])`;
    const {mode} = target;
    if (mode === 'scroll-scroller' || mode === 'scroll-rail') {
      const pseudo = mode === 'scroll-scroller' ? 'thumb' : 'track';
      for (const [suffix, mask] of [['', 0], [':hover', hoverBit], [':active', hoverBit | pressedBit]] as const) {
        const style = readFace(recipe.faces[recipe.states[mask]]);
        add(`${selector}::-webkit-scrollbar-${pseudo}${suffix}`, face(style));
      }
      continue;
    }
    const tint = glass && glassTint[target.part];
    const selectors = cases(target, recipe.states);
    for (const [index, group] of selectors) {
      const style = readFace(recipe.faces[index]);
      if (!hasGround && target.part === 'container.ground') style.bg = hex(recipe.solidBg) ?? style.bg;
      const declarations = face(style, target.cut);
      if (tint && style.bg) declarations['background-color'] = `color-mix(in srgb, ${style.bg} ${tint}%, transparent)`;
      if (mode === 'rail' && style['rail.color'] && style['rail.width'] !== '0px') {
        declarations['--omgui-rail-color'] = style['rail.color'];
        declarations['--omgui-rail-width'] = style['rail.width'] ?? '1px';
        declarations['--omgui-rail-gap'] = style['rail.gap'] ?? '0px';
      }
      if (mode === 'slider-rail' && style.fg) {
        add(`${selector} + div`, {'--color-accent': style.fg});
      }
      if (mode === 'check' && style.fg) {
        declarations['--color-on-accent'] = style.fg;
        declarations['--omgui-check-fg'] = style.fg;
      }
      if (style.bg && (target.part.startsWith('button.') || target.part.startsWith('input.') ||
        target.part.startsWith('editor.') || target.part === 'tile.tab' || target.part === 'pick.field')) {
        declarations['background-image'] = 'none'; // Astryx hover overlay must not double-tint a Rust recipe.
      }
      add(selectors.size === 1 ? selector : `${selector}:where(${group.join(', ')})`, declarations);
    }
  }
}
