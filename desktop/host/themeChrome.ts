import type {ThemeSnapshot} from '../shared/theme';

type Material = 'none' | 'mica' | 'acrylic' | 'tabbed';
export interface WindowTheme {
  background?: string; opacity: number; material: Material;
  bg: number | null; fg: number | null; border: number | null; darkCaption: boolean;
  mainWidth?: number; mainHeight?: number; detachWidth?: number; detachHeight?: number;
  minWidth?: number; minHeight?: number;
}
function colorref(css?: string) {
  if (!css || !/^#[a-f\d]{6}(?:[a-f\d]{2})?$/i.test(css)) return null;
  return Number.parseInt(css.slice(5, 7) + css.slice(3, 5) + css.slice(1, 3), 16);
}
export function windowTheme({values: v, variant, sources}: ThemeSnapshot): WindowTheme {
  const plain = v['window.plain'] === 'true';
  const backdrop = plain ? 'none' : v['window.backdrop'];
  const opacity = plain ? 1 : Number(v['window.opacity'] ?? 1);
  const bg = colorref(v['window.caption.bg']), fg = colorref(v['window.caption.fg']), border = colorref(v['window.border']);
  const size = (key: string) => {
    const path = `layout.${key}`, value = Number(v[path]);
    return sources[path] && !sources[path].startsWith('Built-in (') && Number.isFinite(value) && value > 0 ? Math.round(value) : undefined;
  };
  const material: Material = backdrop === 'mica-alt' ? 'tabbed' : backdrop === 'blur' ? 'acrylic' : backdrop === 'acrylic' || backdrop === 'mica' ? backdrop : 'none';
  return {background: /^#[a-f\d]{6}(?:[a-f\d]{2})?$/i.test(v['color.ground']) ? v['color.ground'].slice(0, 7) : undefined,
    opacity: Number.isFinite(opacity) ? Math.max(0.3, Math.min(1, opacity)) : 1, material, bg, fg, border,
    darkCaption: variant === 'dark' && (bg !== null || fg !== null || border !== null),
    mainWidth: size('main.width'), mainHeight: size('main.height'), detachWidth: size('detach.width'), detachHeight: size('detach.height'),
    minWidth: size('min.width'), minHeight: size('min.height')};
}
