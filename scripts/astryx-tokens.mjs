import {readFileSync, writeFileSync} from 'node:fs';
import {neutralTheme} from '@astryxdesign/theme-neutral/built';

const output = new URL('../crates/omgui-theme/src/astryx.rs', import.meta.url);
const version = JSON.parse(readFileSync(new URL('../node_modules/@astryxdesign/theme-neutral/package.json', import.meta.url))).version;
const coreCss = readFileSync(new URL(import.meta.resolve('@astryxdesign/core/astryx.css')), 'utf8');
const tokens = neutralTheme.tokens;

function token(name, depth = 0) {
  if (depth === 8) throw new Error(`Recursive Astryx token: ${name}`);
  const value = tokens[`--${name}`] ?? coreCss.match(new RegExp(`(?:^|[;{])\\s*--${name}:\\s*([^;}]+)`))?.[1];
  if (!value) throw new Error(`Missing Astryx token: ${name}`);
  const ref = /^var\(--([a-z0-9-]+)\)$/.exec(value.trim());
  return ref ? token(ref[1], depth + 1) : value.trim();
}

// Native semantic roles. The terminal and attachment chips have no web
// component equivalent; use Neutral's syntax/status colors for those roles.
const palette = {
  Ground: 'background-surface', Side: 'background-body', Card: 'background-card',
  Raised: 'background-muted', Hover: 'overlay-hover', Selected: 'accent-muted',
  Line: 'border', LineStrong: 'border-emphasized', Text: 'text-primary',
  Text2: 'text-secondary', Text3: 'icon-secondary', Accent: 'accent', OnAccent: 'on-accent',
  Ok: 'text-success', Warn: 'text-warning', Danger: 'text-error',
  AddedBg: 'syntax-added', RemovedBg: 'syntax-removed', CursorRing: 'info', Scrim: 'overlay', Shadow: 'shadow',
  Term0: ['text-primary', 'syntax-background'], Term1: ['syntax-tag', 'error'], Term2: 'syntax-string', Term3: 'syntax-attribute',
  Term4: ['syntax-function', 'info'], Term5: ['syntax-keyword', 'border-purple'], Term6: 'syntax-property',
  Term7: ['border-emphasized', 'text-gray'], Term8: 'border-control', Term9: 'text-error', Term10: 'text-success',
  Term11: ['text-warning', 'warning'], Term12: 'text-info', Term13: 'text-purple', Term14: 'text-cyan',
  Term15: ['background-surface', 'text-primary'],
  Mention: 'text-info', Chip1: 'text-orange', Chip2: 'text-blue', Chip3: 'text-purple',
  Chip4: 'text-green', Chip5: 'text-pink', EffortHandle: 'accent',
  SyntaxComment: 'syntax-comment', SyntaxVariable: 'syntax-variable', SyntaxString: 'syntax-string',
  SyntaxType: 'syntax-type', SyntaxFunction: 'syntax-function', SyntaxKeyword: 'syntax-keyword',
  SyntaxSupport: 'syntax-property', SyntaxNumber: 'syntax-number', SyntaxConstant: 'syntax-constant',
  ShimmerBase: 'text-secondary', ShimmerPeak: 'accent', ShimmerMid: 'accent', Loader: 'accent', Done: 'text-success',
  Focus: 'info', Info: 'text-info', ControlBorder: 'border-control', Pressed: 'overlay-pressed',
  DangerFill: 'error-muted', OnDangerFill: 'on-error-muted', WarnFill: 'warning-muted',
  OnWarnFill: 'on-warning-muted', DisabledText: 'text-disabled',
};

function rustColor(name, mode, alpha = 1) {
  let value = token(name);
  const mix = /^color-mix\(in srgb, var\(--([a-z0-9-]+)\) (\d+)%, transparent\)$/.exec(value);
  if (mix) return rustColor(mix[1], mode, alpha * Number(mix[2]) / 100);
  const modes = /^light-dark\((#[\da-f]{6,8}),\s*(#[\da-f]{6,8})\)$/i.exec(value);
  if (modes) value = modes[mode + 1];
  if (!/^#[\da-f]{6}([\da-f]{2})?$/i.test(value)) throw new Error(`${name}: unsupported native color ${value}`);
  const rgb = value.slice(1, 7).match(/../g).map(channel => Number.parseInt(channel, 16)).join(', ');
  const opacity = value.length === 9 ? `${Number.parseInt(value.slice(7), 16)}.0 / 255.0` : '';
  const factor = [alpha === 1 ? '' : float(alpha), opacity].filter(Boolean).join(' * ');
  return factor ? `Color::from_rgba8(${rgb}, ${factor})` : `Color::from_rgb8(${rgb})`;
}

function length(name) {
  const match = /^([0-9.]+)(rem|px)$/.exec(token(name));
  if (!match) throw new Error(`Unsupported native length: ${name}`);
  return Number(match[1]) * (match[2] === 'rem' ? 16 : 1);
}

function float(n) { return Number.isInteger(n) ? `${n}.0` : String(n); }
function lengths(name, roles, names) {
  return `pub(super) const ${name}: [f32; ${roles}::COUNT] = [${names.map(n => float(length(n))).join(', ')}];`;
}

const source = [
  `// Generated from @astryxdesign/theme-neutral ${version}. Run npm run theme:generate.`,
  'use super::{ColorRole as C, RadiusRole, SpaceRole, TextRole};',
  'use crate::model::Color;',
  '',
  'const fn colors(entries: [(C, Color); C::COUNT]) -> [Color; C::COUNT] {',
  '    let mut result = [Color::TRANSPARENT; C::COUNT];',
  '    let mut covered = 0u128;',
  '    let mut i = 0;',
  '    while i < entries.len() {',
  '        let (role, color) = entries[i];',
  '        let bit = 1u128 << role as usize;',
  '        assert!(covered & bit == 0, "duplicate Astryx color role");',
  '        covered |= bit;',
  '        result[role as usize] = color;',
  '        i += 1;',
  '    }',
  '    result',
  '}',
  ...['LIGHT', 'DARK'].map((mode, i) => `\npub(super) const ${mode}: [Color; C::COUNT] = colors([\n${Object.entries(palette).map(([role, name]) => `    (C::${role}, ${rustColor(`color-${Array.isArray(name) ? name[i] : name}`, i, role === 'ShimmerMid' ? 0.55 : 1)}),`).join('\n')}\n]);`),
  '',
  lengths('TEXT', 'TextRole', ['text-heading-2-size', 'text-heading-3-size', 'text-body-size', 'font-size-base', 'font-size-sm', 'font-size-sm']),
  lengths('SPACE', 'SpaceRole', ['spacing-1', 'spacing-2', 'spacing-3', 'spacing-4', 'spacing-6', 'spacing-6']),
  lengths('RADII', 'RadiusRole', ['radius-inner', 'radius-inner', 'radius-element', 'radius-container', 'radius-full', 'radius-chat']),
  `pub(super) const LINE_HEIGHT: f32 = ${float(Number(token('text-body-leading')))};`,
  '',
].join('\n');

if (process.argv.includes('--check')) {
  if (readFileSync(output, 'utf8') !== source) throw new Error('Astryx tokens are stale; run npm run theme:generate.');
} else {
  writeFileSync(output, source);
}
