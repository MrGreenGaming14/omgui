import type {ThemeSnapshot} from '../shared/theme';

const builtIns = {system: true, light: true, dark: true, 'omgui-aurora-glass': true};
export const isUserTheme = (id: string) => !Object.hasOwn(builtIns, id);
type Choices = ThemeSnapshot['choices'];

export function availableThemeId(name: string, choices: Choices) {
  const stem = name.normalize('NFKD').toLowerCase().replace(/\p{M}/gu, '')
    .replace(/[^a-z0-9]+/g, '-').slice(0, 112).replace(/^-+|-+$/g, '') || 'theme';
  const taken = new Set(choices.map(choice => choice.id));
  let id = stem;
  for (let n = 2; !isUserTheme(id) || taken.has(id); n++) id = `${stem}-${n}`;
  return id;
}

export function dependentThemes(id: string, choices: Choices) {
  const affected = new Set([id]);
  const children = new Map<string, string[]>();
  for (const choice of choices) {
    if (!choice.extends) continue;
    const list = children.get(choice.extends);
    if (list) list.push(choice.id);
    else children.set(choice.extends, [choice.id]);
  }
  for (const parent of affected) for (const child of children.get(parent) ?? []) affected.add(child);
  return choices.filter(choice => choice.id !== id && affected.has(choice.id));
}

export const recipeStates = ['base', 'hover', 'pressed', 'selected', 'selected_hover', 'disabled', 'focused'] as const;
const recipeFields = ['bg', 'fg', 'border', 'border_width', 'radius', 'shadow', 'shadow_x', 'shadow_y', 'shadow_blur', 'padding', 'padding_x', 'padding_y'];
const cuts = ['cut.top_left', 'cut.top_right', 'cut.bottom_left', 'cut.bottom_right'];
const rail = ['rail.color', 'rail.width', 'rail.gap'];
const optionalTokens = [
  'icon.stroke', 'window.ground.fit', 'window.ground.align', 'window.ground.opacity', 'window.ground.tint',
  'window.ground.attach', 'window.ground.min_contrast', 'window.ground.gradient.angle', 'window.ground.gradient.stops',
  'window.ground.pattern.kind', 'window.ground.pattern.color', 'window.ground.pattern.spacing', 'window.ground.pattern.size', 'window.ground.pattern.seed',
];

export function keyGroups(values: ThemeSnapshot['values'], overrides: ThemeSnapshot['overrides']) {
  const tokens = new Map<string, string[]>();
  const recipes = new Map<string, string[]>();
  const keys = new Set([...Object.keys(values), ...Object.keys(overrides), ...optionalTokens]);
  for (const role of ['ui', 'title', 'heading', 'body', 'label', 'caption', 'mono']) {
    keys.add(`font.${role}`);
    for (const field of ['family', 'weight', 'style', 'stretch']) keys.add(`font.${role}.${field}`);
  }
  for (const key of [...keys].sort()) {
    const recipe = /^(style\.[^.]+\.[^.]+)\.(.+)$/.exec(key);
    const groups = recipe ? recipes : tokens;
    const group = recipe ? recipe[1] : key.startsWith('window.ground.') ? 'window.ground' : key.split('.', 1)[0];
    const keysInGroup = groups.get(group);
    if (keysInGroup) keysInGroup.push(key);
    else groups.set(group, [key]);
  }
  return {tokens, recipes};
}

export function recipeKeys(part: string, state: string, known: readonly string[]) {
  const prefix = `${part}.${state}.`;
  const fields = part === 'style.sidebar.list' ? rail : part === 'style.button.new_session' || part === 'style.tile.tab'
    ? [...recipeFields, ...cuts] : recipeFields;
  return [...new Set([...fields.map(field => prefix + field), ...known.filter(key => key.startsWith(prefix))])];
}

function parseColor(hex: string | undefined) {
  if (!hex || !/^#[a-f\d]{6}(?:[a-f\d]{2})?$/i.test(hex)) return undefined;
  const channels = [1, 3, 5].map(index => Number.parseInt(hex.slice(index, index + 2), 16) / 255);
  return {channels, alpha: hex.length === 9 ? Number.parseInt(hex.slice(7), 16) / 255 : 1};
}

export function contrastRatio(foreground: string | undefined, background: string | undefined) {
  const fg = parseColor(foreground), bg = parseColor(background);
  if (!fg || !bg || bg.alpha < 1) return null;
  const luminance = (channels: number[]) => {
    const [red, green, blue] = channels.map(channel => channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4);
    return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
  };
  const text = luminance(fg.channels.map((channel, i) => channel * fg.alpha + bg.channels[i] * (1 - fg.alpha)));
  const ground = luminance(bg.channels);
  return (Math.max(text, ground) + 0.05) / (Math.min(text, ground) + 0.05);
}
