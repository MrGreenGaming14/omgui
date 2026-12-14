import {getIconRegistry, registerIcons, type IconName} from '@astryxdesign/core/Icon';
import {cloneElement, isValidElement, type ReactElement} from 'react';
import type {ThemeSnapshot} from '../shared/theme';
import {hex, length, number, paintRecipes, type Declarations} from './themeRecipes';

type Values = ThemeSnapshot['values'];
type Asset = ThemeSnapshot['assets'][number];
const sans = 'system-ui, "OMGUI Emoji", sans-serif';
const mono = 'ui-monospace, "OMGUI Emoji", monospace';
const colorTokens: Record<string, string[]> = {
  ground: ['background-surface'], side: ['background-body'], card: ['background-card', 'background-popover'],
  raised: ['background-muted'], hover: ['overlay-hover', 'neutral'], pressed: ['overlay-pressed'],
  selected: ['accent-muted'], line: ['border'], 'line.strong': ['border-emphasized', 'track', 'skeleton'],
  'line.control': ['border-control'], text: ['text-primary', 'icon-primary'], 'text.2': ['text-secondary'],
  'text.3': ['icon-secondary'], 'text.disabled': ['text-disabled', 'icon-disabled'],
  accent: ['accent', 'text-accent', 'icon-accent'], 'on.accent': ['on-accent'], focus: ['info'],
  info: ['text-info'], ok: ['text-success', 'success', 'icon-green'], warn: ['text-warning', 'warning'],
  'warn.fill': ['warning-muted'], 'on.warn.fill': ['on-warning-muted'], danger: ['text-error', 'error'],
  'danger.fill': ['error-muted'], 'on.danger.fill': ['on-error-muted'],
  'diff.added': ['syntax-added'], 'diff.removed': ['syntax-removed'], scrim: ['overlay'], shadow: ['shadow'],
  'syntax.comment': ['syntax-comment'], 'syntax.variable': ['syntax-variable'], 'syntax.string': ['syntax-string'],
  'syntax.type': ['syntax-type'], 'syntax.function': ['syntax-function'], 'syntax.keyword': ['syntax-keyword'],
  'syntax.support': ['syntax-attribute', 'syntax-property'], 'syntax.constant': ['syntax-constant'],
  'syntax.number': ['syntax-number'],
};
const colorRoles = ['text.3', 'cursor.ring', 'mention', 'chip.1', 'chip.2', 'chip.3', 'chip.4', 'chip.5',
  'effort.handle', 'shimmer.base', 'shimmer.mid', 'shimmer.peak', 'loader', 'done', 'focus'];
const resizeRoles = {
  pill: [], chip: ['inner'], row: ['element'], card: ['container'], dot: ['full'], composer: ['page', 'chat'],
};
// Named logical sizes projected onto the Astryx 4px spacing ladder.
const spacingStops = [[0, ''], [1, 'xs'], [2, 's'], [3, 'm'], [4, 'l'], [6, 'xl']] as const;
const spacingDefaults: Record<string, number> = {xs: 4, s: 8, m: 12, l: 16, xl: 24};
const spacingSteps = [0.5, 1, 1.5, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
const textTargets = {
  title: ['heading-1', 'heading-2'], heading: ['heading-3', 'heading-4', 'heading-5', 'heading-6', 'large'],
  body: ['body'], label: ['label'], caption: ['supporting'], mono: ['code'],
};
const fontTargets: Record<string, string> = {body: 'body', heading: 'heading', mono: 'code'};
const fontSizes: Record<string, string> = {title: 'xl', heading: 'lg', body: 'base', caption: 'sm'};
const stretchNames = ['ultra-condensed', 'extra-condensed', 'condensed', 'semi-condensed', 'normal', 'semi-expanded',
  'expanded', 'extra-expanded', 'ultra-expanded'];
const fontStyles = ['normal', 'italic', 'oblique'];
const layouts = ['composer.width', 'nav.width', 'activity.width', 'activity.icon.width', 'list.width', 'popup.width',
  'content.width', 'label.column', 'composer.inset', 'window.width', 'window.height', 'dialog.width', 'tall.height',
  'bar.height', 'scrollbar.width', 'todos.height', 'tile.bar.height'];
const assetMime: Record<Asset['kind'], string[]> = {
  font: ['font/ttf', 'font/otf', 'font/collection', 'font/woff', 'font/woff2'],
  image: ['image/png', 'image/jpeg', 'image/webp'],
  icon: ['image/png', 'image/webp', 'image/svg+xml'],
};
const fixedIcons = ['chat', 'loader-circle', 'circle-check', 'plus', 'maximize', 'minimize', 'lock', 'file-code',
  'file-text', 'folder', 'search', 'chevron-down', 'chevron-up', 'chevron-left', 'chevron-right', 'chevrons-left',
  'chevrons-right', 'x', 'check', 'triangle-alert', 'circle-alert', 'circle-x', 'info', 'calendar', 'clock', 'external-link',
  'menu', 'ellipsis', 'upload', 'arrow-up', 'arrow-down', 'arrow-left', 'arrow-right', 'arrow-up-down', 'filter', 'eye-off',
  'mic', 'square', 'pin', 'pin-off', 'copy', 'trash-2', 'panel-left', 'settings', 'sparkles', 'volume-2', 'refresh-cw',
  'columns-2', 'check-check', 'pencil', 'notebook-pen', 'gauge', 'wrench', 'grip-vertical'];
const iconAssets: Record<IconName, string> = {
  close: 'x', chevronDown: 'chevron-down', chevronLeft: 'chevron-left', chevronRight: 'chevron-right',
  chevronsLeft: 'chevrons-left', chevronsRight: 'chevrons-right', check: 'check', success: 'circle-check',
  error: 'circle-x', warning: 'triangle-alert', info: 'info', calendar: 'calendar', clock: 'clock',
  externalLink: 'external-link', menu: 'menu', moreHorizontal: 'ellipsis', search: 'search', upload: 'upload',
  arrowUp: 'arrow-up', arrowDown: 'arrow-down', arrowsUpDown: 'arrow-up-down', funnel: 'filter',
  eyeSlash: 'eye-off', viewColumns: 'columns-2', copy: 'copy', checkDouble: 'check-check', wrench: 'wrench',
  stop: 'square', microphone: 'mic', drag: 'grip-vertical',
};

// Keep built-in glyphs as fallbacks. Mark them once, before the first mount
// (including Astryx's internal glyphs); switching palettes needs no React render.
const markedIcons = getIconRegistry();
registerIcons(Object.fromEntries((Object.keys(iconAssets) as IconName[]).flatMap(name => {
  const icon = markedIcons[name];
  return isValidElement(icon) ? [[name, cloneElement(icon as ReactElement<Record<string, unknown>>, {
    'data-omgui-icon': iconAssets[name],
  })]] : [];
})));

const cssKey = (name: string) => name.replaceAll('.', '-');
function oneOf<T extends string>(value: string | undefined, options: readonly T[]) {
  return options.find(option => option === value);
}
function weight(value: string | undefined) {
  const n = number(value, 100, 900);
  return n === undefined ? undefined : String(n);
}
function family(value: string | undefined) {
  if (value && value.length <= 128 && !/[\u0000-\u001f\u007f]/.test(value)) return value;
}
const quoted = (name: string) => `"${name.replaceAll('\\', '\\\\').replaceAll('"', '\\"')}"`;

const base64 = /[A-Za-z0-9+/]+={0,2}$/y;
function dataImageOrFont(asset: Asset) {
  if (typeof asset.url !== 'string' || asset.url.length > (asset.kind === 'icon' ? 512_000 : 28_000_000)) return;
  const prefix = assetMime[asset.kind]?.some(mime => asset.url.startsWith(`data:${mime};base64,`));
  if (!prefix) return;
  const data = asset.url.indexOf(',') + 1;
  base64.lastIndex = data;
  if (asset.url.length > data && (asset.url.length - data) % 4 === 0 && base64.test(asset.url)) {
    return `url("${asset.url}")`;
  }
}

function tokens(values: Values) {
  const out: Declarations = {};
  const put = (name: string, value: string | undefined) => { if (value !== undefined) out[name] = value; };
  for (const [role, names] of Object.entries(colorTokens)) {
    const paint = hex(values[`color.${role}`]);
    for (const name of names) put(`--color-${name}`, paint);
  }
  // Invert the warning text and ground colors, but don't make the numeral translucent.
  put('--color-on-warning', hex(values['color.ground'])?.slice(0, 7));
  for (const role of colorRoles) put(`--omgui-color-${cssKey(role)}`, hex(values[`color.${role}`]));
  put('--focus-outline-color', hex(values['color.focus']));
  put('--color-syntax-added-marker', hex(values['color.ok']));
  put('--color-syntax-removed-marker', hex(values['color.danger']));
  for (let i = 0; i < 16; i++) put(`--omgui-term-${i}`, hex(values[`color.term.${i}`]));
  for (const [role, names] of Object.entries(resizeRoles)) {
    const px = length(values[`radius.${role}`]);
    put(`--omgui-radius-${role}`, px);
    for (const name of names) put(`--radius-${name}`, px);
  }
  for (const name of ['muted', 'disabled', 'tint', 'hover']) {
    const n = number(values[`alpha.${name}`], 0, 1);
    if (n !== undefined) put(`--omgui-alpha-${name}`, String(n));
  }
  const layoutBounds: Record<string, [number, number]> = {'scrollbar.width': [2, 24]};
  for (const name of layouts) put(`--omgui-layout-${cssKey(name)}`, length(values[`layout.${name}`], ...(layoutBounds[name] ?? [0, 16384] as const)));
  for (const name of ['height', 'prose', 'code', 'terminal']) {
    const n = number(values[`line.${name}`], 0.8, 3);
    if (n !== undefined) put(`--omgui-line-${name}`, String(n));
  }
  const scale = number(values['scale.space'], 0.5, 3) ?? 1;
  const spacing = spacingStops.map(([, role]) => role ? number(values[`space.${role}`], 0, 4096) ?? spacingDefaults[role] * scale : 0);
  if (spacing.some((n, i) => i && n !== spacingDefaults[spacingStops[i][1]])) {
    for (const step of spacingSteps) {
      let right = spacingStops.findIndex(([stop]) => stop >= step);
      if (right < 0) right = spacingStops.length - 1;
      const left = right - 1;
      const ratio = (step - spacingStops[left][0]) / (spacingStops[right][0] - spacingStops[left][0]);
      const value = spacing[left] + (spacing[right] - spacing[left]) * ratio;
      put(`--spacing-${String(step).replace('.', '-')}`, `${Math.max(0, value)}px`);
    }
  }
  put('--omgui-gutter', length(values['space.gutter']));
  for (const [role, targets] of Object.entries(textTargets)) {
    const size = length(values[`text.${role}`], 1, 1024);
    const name = family(values[`font.${role}.family`]) ?? (role === 'mono' ? undefined : family(values['font.ui.family']));
    const fallback = role === 'mono' ? mono : sans;
    const stack = name && (/^(?:default|monospace|sans-serif|system-ui|ui-monospace)$/i.test(name)
      ? fallback : `${quoted(name)}, ${fallback}`);
    const fontWeight = weight(values[`font.${role}.weight`]);
    const leading = out[role === 'mono' ? '--omgui-line-code' : '--omgui-line-height'];
    put(`--omgui-font-${role}`, stack);
    put(`--omgui-font-${role}-style`, oneOf(values[`font.${role}.style`], fontStyles));
    put(`--omgui-font-${role}-stretch`, oneOf(values[`font.${role}.stretch`], stretchNames));
    if (fontTargets[role]) put(`--font-family-${fontTargets[role]}`, stack);
    if (fontSizes[role]) put(`--font-size-${fontSizes[role]}`, size);
    for (const type of targets) {
      put(`--text-${type}-size`, size);
      put(`--text-${type}-weight`, fontWeight);
      put(`--text-${type}-leading`, leading);
    }
  }
  const title = number(values['text.title'], 1, 1024);
  if (title !== undefined) for (let i = 1; i <= 3; i++) put(`--text-display-${i}-size`, `${title * (2.4 - 0.3 * i)}px`);

  const cycle = number(values['motion.shimmer.cycle'], 400, 10_000) ?? 1800;
  const frame = number(values['motion.frame'], 16, 500) ?? 16;
  const turns = number(values['motion.spinner.turns'], 0, 8) ?? 2;
  put('--omgui-motion-cycle', `${cycle}ms`);
  // The default 16ms frame matches display refresh, so the shimmer sweeps
  // continuously and CSS samples it per frame. Larger explicit frames are
  // quantized into discrete steps for the shimmer only.
  put('--omgui-motion-shimmer-timing', frame === 16 ? 'linear' : `steps(${Math.max(1, Math.round(cycle / frame))})`);
  put('--omgui-motion-spin', `${turns}turn`);
  if (turns === 0) put('--omgui-motion-rotor', 'none');
  const band = number(values['motion.shimmer.band'], 0.5, 10);
  if (band !== undefined) put('--omgui-motion-band', `${band}ch`);
  const stroke = number(values['icon.stroke'], 0.5, 4);
  const iconScale = number(values['icon.scale'], 0.5, 2);
  if (stroke !== undefined) put('--omgui-icon-stroke', String(stroke));
  if (iconScale !== undefined) put('--omgui-icon-scale', String(iconScale));
  for (const part of ['caption.bg', 'caption.fg', 'border']) put(`--omgui-window-${cssKey(part)}`, hex(values[`window.${part}`]));
  return out;
}

function gradient(angle: string | undefined, json: string | undefined) {
  if (!json || json.length > 8192) return;
  try {
    const stops: unknown = JSON.parse(json);
    if (!Array.isArray(stops) || stops.length < 2 || stops.length > 128) return;
    const paints: string[] = [];
    let previous = 0;
    for (const stop of stops) {
      if (!Array.isArray(stop) || stop.length !== 2 || typeof stop[0] !== 'string' || !hex(stop[0]) ||
        typeof stop[1] !== 'number' || !Number.isFinite(stop[1]) || stop[1] < previous || stop[1] > 1) return;
      paints.push(`${stop[0]} ${stop[1] * 100}%`);
      previous = stop[1];
    }
    return `linear-gradient(${number(angle, -360_000, 360_000) ?? 0}deg, ${paints.join(', ')})`;
  } catch { /* Invalid serialized data does not reach the stylesheet. */ }
}

const alignments: Record<string, string> = {center: 'center', top: 'top', bottom: 'bottom', left: 'left', right: 'right',
  'top-left': 'top left', 'top-right': 'top right', 'bottom-left': 'bottom left', 'bottom-right': 'bottom right'};
const sizes: Record<string, string> = {cover: 'cover', contain: 'contain', fill: '100% 100%', tile: 'auto', center: 'auto'};

function ground(values: Values, assets: ThemeSnapshot['assets'], out: Declarations) {
  if (values['window.plain'] === 'true') return;
  const key = 'window.ground.';
  const image = assets.find(asset => asset.kind === 'image' && asset.name === values[key + 'image']);
  const imageUrl = image && dataImageOrFont(image);
  const colors = gradient(values[key + 'gradient.angle'], values[key + 'gradient.stops']);
  const tint = hex(values[key + 'tint']);
  const color = hex(values[key + 'pattern.color']);
  const pattern = oneOf(values[key + 'pattern.kind'], ['dots', 'grid', 'stars']);
  const spacing = number(values[key + 'pattern.spacing'], 1, 4096) ?? 16;
  const size = Math.min(number(values[key + 'pattern.size'], 0.01, 4096) ?? 1, spacing / 2);
  if (imageUrl) {
    out['--omgui-ground-image'] = imageUrl;
    const fit = values[key + 'fit'];
    out['--omgui-ground-size'] = Object.hasOwn(sizes, fit) ? sizes[fit] : 'cover';
    const align = values[key + 'align'];
    out['--omgui-ground-align'] = Object.hasOwn(alignments, align) ? alignments[align] : 'center';
    if (fit === 'tile') out['--omgui-ground-repeat'] = 'repeat';
    out['--omgui-ground-opacity'] = String(number(values[key + 'opacity'], 0, 1) ?? 1);
  }
  if (colors) out['--omgui-ground-gradient'] = colors;
  if (tint) out['--omgui-ground-tint'] = `linear-gradient(${tint}, ${tint})`;
  if (color && pattern) {
    if (pattern === 'grid') {
      out['--omgui-ground-pattern'] = `linear-gradient(90deg, ${color} ${size}px, transparent ${size}px), linear-gradient(${color} ${size}px, transparent ${size}px)`;
      out['--omgui-ground-pattern-size'] = `${spacing}px ${spacing}px, ${spacing}px ${spacing}px`;
    } else if (pattern === 'dots') {
      out['--omgui-ground-pattern'] = `radial-gradient(circle, ${color} ${size}px, transparent ${size}px)`;
      out['--omgui-ground-pattern-size'] = `${spacing}px ${spacing}px`;
    } else {
      // Repeat a deterministic field of points, not a theme-authored SVG or CSS string.
      const seed = values[key + 'pattern.seed'];
      let state = typeof seed === 'string' && /^\d{1,20}$/.test(seed) ? Number(BigInt(seed) & 0xffffffffn) : 0;
      const rand = () => { state = (Math.imul(state, 1664525) + 1013904223) >>> 0; return state / 4294967296; };
      const stars = Array.from({length: 12}, (_, i) => {
        const radius = size * (0.45 + 0.55 * rand());
        return `radial-gradient(circle at ${(i % 4 + rand()) * 25}% ${(Math.floor(i / 4) + rand()) * 100 / 3}%, ${color} ${radius}px, transparent ${radius}px)`;
      });
      out['--omgui-ground-pattern'] = stars.join(', ');
      out['--omgui-ground-pattern-size'] = `${4 * spacing}px ${3 * spacing}px`;
    }
  }
  if (imageUrl || colors || tint || out['--omgui-ground-pattern']) return values[key + 'attach'] === 'tile' ? 'tile' : 'window';
}

interface Font {asset: Asset; face: FontFace}
interface Applied {id: string; scheme: string | null; sheet?: CSSStyleSheet; fonts: Font[]; glass?: MediaQueryList}
const applied = new WeakMap<HTMLElement, Applied>();
let nextScope = 0;

function syncFonts(root: HTMLElement, state: Applied, assets: ThemeSnapshot['assets']) {
  const doc = root.ownerDocument;
  const Font = doc.defaultView?.FontFace;
  if (!Font) return;
  const fonts: Font[] = [];
  for (const asset of assets) {
    if (asset.kind !== 'font') continue;
    const existing = state.fonts.find(({asset: old}) => old.name === asset.name && old.url === asset.url &&
      old.weight === asset.weight && old.style === asset.style && old.stretch === asset.stretch);
    if (existing) { fonts.push(existing); continue; }
    const name = family(asset.name);
    const source = dataImageOrFont(asset);
    if (!name || !source) continue;
    try {
      const face = new Font(quoted(name), source, {weight: weight(asset.weight), style: oneOf(asset.style, fontStyles),
        stretch: oneOf(asset.stretch, stretchNames)});
      doc.fonts.add(face);
      fonts.push({asset, face});
    } catch { /* Invalid local font descriptors leave the normal font fallback in place. */ }
  }
  for (const old of state.fonts) if (!fonts.includes(old)) doc.fonts.delete(old.face);
  state.fonts = fonts;
}

/** Paint a resolved native snapshot onto one window (and its Astryx portals). */
export function applyTheme(snapshot: ThemeSnapshot | null, root: HTMLElement) {
  const doc = root.ownerDocument;
  let state = applied.get(root);
  if (state?.glass) state.glass.onchange = null;
  if (!snapshot) {
    if (!state) return;
    const sheet = state.sheet;
    if (sheet) doc.adoptedStyleSheets = doc.adoptedStyleSheets.filter(candidate => candidate !== sheet);
    syncFonts(root, state, []);
    root.removeAttribute('data-omgui-theme');
    root.removeAttribute('data-omgui-ground');
    root.removeAttribute('data-omgui-glass');
    if (state.scheme === null) root.removeAttribute('data-theme');
    else root.setAttribute('data-theme', state.scheme);
    applied.delete(root);
    return;
  }
  const Sheet = doc.defaultView?.CSSStyleSheet;
  if (!Sheet) return;
  if (!state) {
    state = {id: `theme-${++nextScope}`, scheme: root.getAttribute('data-theme'), fonts: []};
    applied.set(root, state);
  }
  const sheet = new Sheet();
  const scope = `[data-omgui-theme="${state.id}"]`;
  // CSP stays strict: CSS grammar and selectors are app-owned. A snapshot may
  // supply validated, individually assigned property values, never CSS text.
  const add = (selector: string, paint: Declarations) => {
    const entries = Object.entries(paint);
    if (!entries.length) return;
    const index = sheet.insertRule(`${selector} {}`, sheet.cssRules.length);
    const style = (sheet.cssRules[index] as CSSStyleRule).style;
    for (const [name, value] of entries) style.setProperty(name, value, 'important');
  };
  const {values, assets} = snapshot;
  const base = tokens(values);
  // Restore the original palette and raw recipe slots when compositing is off.
  // Each detached portal document tracks its own OS preference.
  const requested = values['window.glass'] === 'true' && values['window.plain'] !== 'true';
  const view = doc.defaultView;
  if (requested && view?.CSS.supports('backdrop-filter', 'blur(1em)')) {
    state.glass ??= view.matchMedia('(prefers-reduced-transparency: no-preference) and (forced-colors: none)');
    state.glass.onchange = () => applyTheme(snapshot, root);
  }
  const glass = requested && state.glass?.matches === true;
  const attach = requested && !glass ? undefined : ground(values, assets, base);
  if (glass) {
    if (base['--color-background-surface']) base['--omgui-glass-base'] = base['--color-background-surface'];
    for (const [name, amount] of [['body', 58], ['card', 64], ['muted', 60], ['popover', 84]] as const) {
      const key = `--color-background-${name}`;
      if (base[key]) base[key] = `color-mix(in srgb, ${base[key]} ${amount}%, transparent)`;
    }
  }
  base['color-scheme'] = snapshot.variant === 'dark' ? 'dark' : 'light';
  if (values['icon.set'] === 'custom') {
    for (const name of fixedIcons) {
      const icon = assets.find(asset => asset.kind === 'icon' && asset.name === name);
      const url = icon && dataImageOrFont(icon);
      if (!url) continue;
      const target = `${scope} [data-omgui-icon="${name}"]`;
      const selector = `${target}, ${scope} svg.lucide-${name}`;
      add(selector, {'--omgui-icon-mask': url, '--omgui-icon-fallback': 'hidden', '--omgui-icon-paint': 'currentColor'});
      if (name === 'loader-circle') add(`${scope} .astryx-spinner`, {'--omgui-spinner-mask': url, '--omgui-spinner-fallback': 'hidden',
        '--omgui-spinner-paint': 'var(--omgui-color-loader, var(--color-accent))'});
    }
  }
  add(scope, base);
  paintRecipes(snapshot.recipes, scope, {hasGround: attach !== undefined, glass}, add);
  // Keep Astryx's compact intrinsic popovers for the stock layout. An explicit
  // different width can make the picker wider as well as narrow it.
  const popup = base['--omgui-layout-popup-width'];
  if (popup && popup !== '520px') {
    add(`${scope} :is(.tile-popover, .astryx-command-palette, .astryx-popover:has(.astryx-selector-option-row))`, {
      'inline-size': `min(calc(100vw - 2 * var(--spacing-2)), ${popup})`,
    });
  }
  const chrome: Declarations = {};
  if (base['--omgui-window-caption-bg']) chrome['background-color'] = base['--omgui-window-caption-bg'];
  if (base['--omgui-window-caption-fg']) {
    chrome.color = base['--omgui-window-caption-fg'];
    chrome['--color-text-primary'] = chrome.color;
  }
  if (base['--omgui-window-border']) chrome['border-color'] = base['--omgui-window-border'];
  add(`${scope} .detached-tile-header`, chrome);
  syncFonts(root, state, assets);
  const previous = state.sheet;
  doc.adoptedStyleSheets = [...doc.adoptedStyleSheets.filter(candidate => candidate !== previous), sheet];
  state.sheet = sheet;
  root.setAttribute('data-omgui-theme', state.id);
  root.setAttribute('data-theme', snapshot.variant === 'dark' ? 'dark' : 'light');
  root.toggleAttribute('data-omgui-glass', glass);
  if (attach) root.setAttribute('data-omgui-ground', attach);
  else root.removeAttribute('data-omgui-ground');
}
