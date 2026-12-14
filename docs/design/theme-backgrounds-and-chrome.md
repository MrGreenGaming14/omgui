# Theme backgrounds, window chrome, inheritance, icons and motion

> **Historical design at `a0bd80b3`.** Implementation notes and platform observations below refer to the former Rust GUI. Today `omgui-theme` resolves the theme, the Electron renderer applies the tokens and recipes, and the host manages window effects. See [Themes](../themes.md) for current support.

**Status: Implemented in phase 6 ([#590](https://github.com/MrGreenGaming14/omp-gui/issues/590)). Remaining caveats: system backdrops (`window.backdrop`) do not render — the shipped renderer always falls back to no backdrop (an opaque window), independent of whole-window opacity, with one notice; caption background colours are accepted on Windows 11 build 26300 but not displayed (also ignored in native WinForms), while caption foreground and border colours show. Everything else ships as designed.**

This is the phase 6 design for items 12–14 of #590. Phases 1–5 (the theme reference in [docs/themes.md](../themes.md), recipes for every widget, folder themes with fonts) are the base it builds on. Each section below becomes its own sub-issue once agreed, with the acceptance criteria listed here.

Every new key follows the rules the theme layer already has:

- A theme sets only what it changes. An unset key keeps today's look, so the built-in `dark` and `light` themes render exactly as now.
- Colour values take the usual forms: `#hex`, a role, `role@alpha-role`, `role@0.25`.
- Bad values become a `Theme:` notice and are skipped; the rest of the theme applies.
- Files a theme refers to live inside its folder (`<data>/themes/<id>/`), never outside it. Single-file themes can't use file-backed features.
- Every key is added to `docs/themes.md` and its "All keys" list, which the docs test checks.

| Item | Section | Risk | Suggested order |
| --- | --- | --- | --- |
| 12 | [Ground image, gradient and pattern](#1-ground-image-gradient-and-pattern) | Medium | 2 |
| 12 | [Window effects](#2-window-effects-mica-acrylic-opacity) | High (system backdrops unverified) | 6, scope opacity separately |
| 13 | [Caption bar theming](#3-caption-bar-theming) | Low (DWM colours) / High (custom chrome) | 1 |
| 14 | [`extends`](#4-extends--user-theme) | Low | 3 |
| 14 | [Icon tokens](#5-icon-tokens) | Low | 4 |
| 14 | [Animation tokens and reduced motion](#6-animation-tokens-and-reduced-motion) | Low | 5 |

## 1. Ground image, gradient and pattern
**Status: Implemented (phase 6).** Caveat: the software-rendered (tiny-skia) fallback still needs its per-frame budget check.

### Proposed keys

```toml
[window.ground]
image = "images/starfield.jpg"   # path inside the theme folder
fit = "cover"                    # cover | contain | fill | tile | center
align = "center"                 # center | top | bottom | left | right | top-left …
opacity = 1.0                    # 0–1, image only
tint = "ground@0.55"             # colour drawn over the image or pattern; the contrast layer
attach = "window"                # window: one image behind the whole window | tile: repeated per tile

[window.ground.gradient]         # used when there's no image, or under a transparent image
angle = 160                      # degrees, 0 = bottom to top
stops = ["#000000", "#0a0f2a99", "#1a0b2e"]       # evenly spaced; or [["#000000", 0.0], ["#1a0b2e", 1.0]]

[window.ground.pattern]          # procedural, drawn above the gradient and below the tint
kind = "dots"                    # dots | grid | stars
color = "text@0.08"
spacing = 24                     # px, multiplied by scale.space
size = 1.5                       # px
seed = 7                         # stars only: deterministic placement
```

`[ground]`, `[ground.gradient]` and `[ground.pattern]` are accepted aliases for the three tables above; docs and examples use the canonical `[window.ground]` form. When a theme sets a key in both forms, the canonical `window.ground` value wins for that key; keys set in only one form are combined with the other's.

`image`, `gradient` and `pattern` can be combined. Draw order, bottom to top: `color.ground`, gradient, image, pattern, tint, then the tiles.

Images live in `<id>/images/`. Formats: PNG, JPEG and WebP (whatever the `image` crate features we enable decode). Paths are resolved with the same escape check the profile assets use (`omgui_util::fs` rejects `..` and absolute paths), so a theme can't read files outside its folder.

### How iced draws it

- `shell::view` (main window) and `shell::windows::view` (detached windows) wrap their root in `stack![ground_layer(), content]`.
- `ground_layer()` lives in a new `kit/ground.rs`:
  - gradient: a `container` with `Background::Gradient(Gradient::Linear(..))`, which iced 0.14 supports natively.
  - image: `iced::widget::image(handle).content_fit(..).opacity(..)`, sized `Fill`. `tile` uses a `canvas` that draws the image repeatedly.
  - pattern: a `canvas::Program` with a `canvas::Cache`, cleared only on resize or theme generation change.
  - tint: a `container` with a solid background on top.
- For the ground to show, surfaces above it must be translucent. When a theme sets any `window.ground.*` key, the built-in `container.ground` recipe bg becomes transparent, and the theme decides how much of `side`, `card` and so on to let through (for example `style.container.side.base.bg = "side@0.7"`). Nothing changes for themes without `window.ground.*`.
- `TokenSet` gains `ground: Option<GroundSpec>` with the resolved `image::Handle`, so views never touch the filesystem.

### Performance

- Decode once, off the UI thread, when the theme is scanned (`Task::perform` with `spawn_blocking`), the same way theme fonts load today. The `Handle` is kept in the `TokenSet`, so iced's texture cache hits on every frame and the image uploads once per window.
- Cap the decoded size: images larger than 3840 px on the long side are downscaled once at load, with a notice. Files over 20 MB are refused.
- Gradients and tints are a single quad on wgpu. The pattern is cached geometry.
- On the `tiny-skia` backend (used in tests and as a fallback) a full-window image is redrawn in software on every frame. Measure with `scripts/budget.sh`; if a frame goes over budget, fall back to the gradient only on that backend.

### Contrast safety

- Estimate the effective background using both the darkest and brightest samples of the downsampled background after composing the configured layers. Compare against the theme's text colour; this estimates ground contrast, not the contrast of every foreground/surface pair.
- If the estimate is below 4.5:1 (WCAG AA), raise one notice and increase the opacity of a light or dark tint, whichever gives the higher worst-case contrast against the text. If neither can reach the threshold, fall back to a plain background and include that in the notice. A theme can opt out with `ground.min_contrast = 0`; the default is `4.5`.
- An Appearance toggle, **Plain background**, turns off the image, gradient, pattern and window effects for the profile without editing the theme.

### Files touched

`kit/theme/tokens.rs` (`GroundSpec`, parsing, `export_table`), `kit/theme/user.rs` (image files in folder themes, `themes_stamp` covers `images/`), new `kit/ground.rs`, `kit/theme/builtin.rs` (transparent ground when `window.ground.*` is set), `shell/mod.rs` (root `stack!`, async decode in `rescan_themes`), `shell/windows.rs` (detached window root), `settings/appearance.rs` (**Plain background**), `crates/omgui-settings/src/app/profile/archive.rs` (bundle `images/` in profile export), `crates/omgui/Cargo.toml` (`image` features `png`, `jpeg`, `webp`), `docs/themes.md`.

### Risks

- Translucent tiles over a busy image hurt readability even when the average contrast passes. The tint default and the **Plain background** toggle are the mitigations.
- Large images cost GPU memory per window. Capped by the downscale.
- Detached windows differ in size; `cover` crops differently per window. That's expected.

### Acceptance criteria

- A folder theme with `window.ground.image` and `window.ground.tint` shows the image behind every tile in the main and detached windows, within one profile tick of saving.
- A gradient-only theme (`window.ground.gradient`) works as a single file.
- A theme without `window.ground.*` renders pixel-identical to today (snapshot test on both backends).
- A white image with white text produces one contrast notice and a tint that reaches 4.5:1.
- `../` or absolute paths in `window.ground.image` are refused with a notice.
- Idle CPU with a static ground image is unchanged (no redraw loop).
- Profile export of a folder theme carries its images.
- Normalization: a theme written with the `[ground]` aliases renders identically to the same theme written as `[window.ground]`; when both forms set the same key, the `[window.ground]` value wins and keys set in only one form still combine.

## 2. Window effects: Mica, acrylic, opacity
**Status: Implemented with caveats.** Opacity, caption colours and borders ship; `backdrop` does not render in the shipped renderer — a backdrop preference always falls back to no backdrop (an opaque window), independent of whole-window opacity, with one notice (see [the spike](#windows-mica-feasibility-result)).

### Proposed keys

```toml
[window]
backdrop = "mica"        # none | mica | mica-alt | acrylic | blur
opacity = 1.0            # 0.3–1.0, whole-window opacity
```

When a backdrop is active, `color.ground` should have alpha below 1 (for example `#000000b0`) so the effect shows through. With `backdrop = "none"` and `opacity = 1.0` nothing changes.

### Implementation sketch

- **Windows 11 (22H2+), proposed and gated on a visible result.** Create the window with `transparent: true`. The spike obtained the HWND from `RawWindowHandle::Win32` in `iced::window::run`. It called `DwmSetWindowAttribute` with `DWMWA_SYSTEMBACKDROP_TYPE` and `DwmExtendFrameIntoClientArea` with margins `-1`. `DWMSBT_MAINWINDOW` requests Mica; `DWMSBT_TABBEDWINDOW` and `DWMSBT_TRANSIENTWINDOW` are the untested Mica Alt and acrylic variants.
- **Opacity on Windows.** `WS_EX_LAYERED` plus `SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA)`. This works whatever the renderer does with alpha.
- **macOS.** `NSVisualEffectView` behind the content view (`blur` and `acrylic` map to it; `mica` maps to `.underWindowBackground`). The `window-vibrancy` crate already does this and the Windows calls above; adopting it avoids our own `unsafe` code. Opacity: `NSWindow.alphaValue`.
- **Linux.** Opacity works on compositing X11 and Wayland when the surface is transparent. Blur depends on the compositor (KDE's blur protocol only). Treat `backdrop` as unsupported and fall back with a notice.
- **Fallback everywhere.** If the effect can't be applied, draw `color.ground` with its alpha forced to 1 and show one notice per session. Windows 10 gets the fallback.
- Re-apply on theme refresh for every open window (main and detached).

### Files touched

New `shell/windows/effects.rs` (all platform calls, `cfg`-gated), `shell/windows.rs` (`settings_for`, `open_main`, `spawn_at`), `shell/mod.rs` (`refresh_theme` re-applies to every window), `kit/theme/tokens.rs` (`WindowSpec`), `crates/omgui/Cargo.toml` (`window-vibrancy`, or `windows-sys` feature `Win32_Graphics_Dwm` and `Win32_UI_WindowsAndMessaging`), `settings/appearance.rs` (**Plain background** also disables effects), `docs/themes.md`.

### Risks

- **Renderer alpha.** DX12 exposed only `Opaque` in the spike. Vulkan exposed `PreMultiplied` but still showed no visible change. Do not schedule system backdrops until a positive native control and a visible iced result establish that they work on the default Windows path.
- `transparent: true` changes how the first frame and resizes look (flashes of transparent area). Check snap, maximize and DPI changes.
- Translucent windows plus a ground image stack two contrast problems; the contrast check in section 1 has to use the backdrop's worst case (assume white behind light themes, black behind dark).
- Mica follows the desktop wallpaper and the system light/dark setting, not the theme.

### Windows Mica feasibility result

On Windows 11 build `26300.9974` with system transparency effects enabled, a throwaway iced 0.14.0 window used a transparent clear colour and full-client DWM frame extension. With the window focused, the probe captured its client area with the backdrop set to `NONE`, then `MAINWINDOW` (Mica), then `NONE` again.

| Window | Renderer and alpha | Client-area pixels changed, Mica off vs on |
| --- | --- | --- |
| iced, unforced default | wgpu Vulkan, `PreMultiplied` | 0 of 26,496 samples |
| iced, `WGPU_BACKEND=dx12` | wgpu DX12, `Auto` with only `Opaque` available | 0 of 26,496 samples |
| Native WinForms control, same DWM sequence | Native window, no iced renderer | 0 of 5,248 samples |

DWM returned `S_OK` for frame extension, the sets and the reads, but the backdrop read back as `AUTO` in every window. The render did not show Mica. Because the native control also showed no change, this does not isolate the blocker to iced or prove Mica cannot work on Windows. Keep `window.backdrop` out of the initial implementation proposal; assess whole-window `opacity` separately. The spike did not test opacity.

### Acceptance criteria

- On Windows 11 22H2+, `backdrop = "mica"` with a translucent `ground` shows Mica in the main and detached windows, and turns off cleanly when the key is removed (one profile tick).
- `opacity = 0.85` makes every window 85% opaque on Windows and macOS.
- On Windows 10, Linux without blur, and the `tiny-skia` backend, the theme renders with an opaque ground and one notice.
- No `unsafe` outside `shell/windows/effects.rs`.

## 3. Caption bar theming
**Status: Implemented (Option A).** Caption foreground and border colours apply on Windows 11 (build 22000+); the caption background colour is accepted but not displayed on build 26300 (also ignored in native WinForms). Windows 10 (1809+) gets dark captions from opted-in dark themes. Option B is not scheduled.

### Option A: colour the native caption (decided)

**Decision: keep native captions by default; theme colours apply only when a theme opts in.** With no `caption.*` or window `border` keys, the native caption and border are kept.

```toml
[window]
caption.bg = "side"       # caption bar background
caption.fg = "text"       # caption title colour
border = "line"           # 1 px window border
```

A theme can use `caption.bg = "side"`, `caption.fg = "text"` and `border = "line"` for a matching title bar. The value `"system"` restores the default for that field.

- **Windows 11 (build 22000+).** `DwmSetWindowAttribute` with `DWMWA_CAPTION_COLOR` (35), `DWMWA_TEXT_COLOR` (36) and `DWMWA_BORDER_COLOR` (34). Colours are `COLORREF`, so alpha is dropped.
- **Windows 11 build 26300 caveat.** DWM accepts `DWMWA_CAPTION_COLOR` (returns `S_OK`) but does not display the caption background — confirmed in a native WinForms probe; `DWMWA_TEXT_COLOR` and `DWMWA_BORDER_COLOR` do display.
- **Windows 10 (1809+).** Only `DWMWA_USE_IMMERSIVE_DARK_MODE` (20): set it for dark themes, so at least the caption is dark.
- **macOS.** Set the window appearance to dark or light from the theme's `base`; optional `titlebar_transparent` and `fullsize_content_view` through iced's macOS platform settings so the `side` colour shows through.
- **Linux.** Server-side decorations follow the desktop theme. Set winit's dark/light theme preference where available; otherwise nothing.
- Applied on window open and on every theme refresh, for main and detached windows.

Keeps everything native: snap layouts on the maximize button, the system menu, double-click to maximize, accessibility, rounded corners and shadow.

### Option B: custom chrome (later, opt-in)

```toml
[window]
chrome = "custom"         # native (default) | custom
```

- `decorations: false`, then draw a title bar row in `shell::view`: drag area (`window::drag`), minimize, maximize and close buttons (`window::minimize`, `window::toggle_maximize`, `window::close`), and resize handles on the edges (`window::drag_resize`).
- Styled by new recipes `button.caption` and `button.caption-close`, and `container.caption`.
- Lets the top bar share the caption row and saves vertical space.

Trade-offs: loses the Windows 11 snap-layout flyout (it needs `WM_NCHITTEST` returning `HTMAXBUTTON`, which iced can't do without subclassing the HWND), and we have to re-create double-click to maximize, the system menu (Alt+Space), edge-resize hit areas, the native shadow (`undecorated_shadow` helps on Windows), and screen-reader names for the buttons. Higher maintenance per platform. Recommend Option B only if Option A ships and users still ask for it.

### Files touched

New `shell/windows/effects.rs` (shared with section 2), `shell/windows.rs` (`open_main`, `spawn_at`, `settings_for`), `shell/mod.rs` (`refresh_theme`), `kit/theme/tokens.rs` (`WindowSpec`), `crates/omgui/Cargo.toml` (`windows-sys` feature `Win32_Graphics_Dwm`), `docs/themes.md`. Option B adds a title bar view in `shell/mod.rs` and recipes in `kit/theme/builtin.rs`.

### Risks

- Option A: low. DWM calls fail silently on older builds; check the return value and skip.
- Option B: see the trade-offs above; also input conflicts between the drag area and tile drag-and-drop.

### Acceptance criteria

- Option A: on Windows 11, the main and detached captions stay native with no configured keys. An opted-in theme changes their colours within one profile tick; removing the keys or setting `"system"` restores native colours. On Windows 10 an opted-in dark theme gets a dark caption.
- Option B (if pursued): every native caption action has an equivalent (drag, double-click maximize, Alt+Space menu, edge resize, Narrator names), checked on Windows, macOS and one Linux desktop.

## 4. `extends = "<user-theme>"`
**Status: Implemented.** Chain validation, save-as-extend, and profile export of chains ship as described.

### Proposed key

```toml
name = "Outer Space (Mars)"
extends = "outer-space"     # another user theme's id

[color]
accent = "#ff8a5c"
```

A theme sets either `base` or `extends`, not both. Supplying both is a configuration error. With `extends`, the base variant comes from the parent chain.

### Resolution order

1. Follow `extends` up to the root theme, which must set `base`.
2. Apply, in order: built-in `base`, root theme, each child down to the active theme, then profile overrides.
3. Each layer goes through `apply_table` on its own, so role references resolve against the layer they're written in plus everything above it (as overrides do today).
4. Folder assets (fonts, images, icons) resolve relative to the theme that names them. Fonts from every theme in the chain load.

### Errors

- **Cycles.** `scan_themes` walks each chain with a visited set. Every theme in a cycle is skipped with one notice naming it, for example `themes a → b → a form a cycle`.
- **Missing parent.** The theme is skipped with a notice. A profile using it falls back the same way an unknown theme does today.
- **Depth.** Chains longer than 8 are refused.
- **Both `base` and `extends`.** The theme is skipped with a notice.
- `extends` can't name `dark`, `light` or `system`; use `base`.

### Save, export and share

- **Save as theme** keeps today's behaviour (a self-contained theme) and adds a checkbox, **Extend the current theme**, which writes `extends = "<active id>"` plus only the overrides.
- **Export resolved theme** stays fully flattened.
- Profile export bundles every theme in the chain.
- Editing a parent hot-reloads its children (`themes_stamp` already covers the folder).

### Files touched

`kit/theme/user.rs` (`UserTheme.extends`, chain validation in `scan_themes`, `chain(id)`), `kit/theme/mod.rs` (`resolve` applies the chain), `settings/appearance.rs` (show "extends X" in **Your themes**, the save checkbox), `crates/omgui-settings/src/app/profile/archive.rs` (bundle the chain), `kit/theme/tests.rs`, `docs/themes.md`.

### Risks

Low. Deleting a parent breaks its children; the delete confirmation should name them.

### Acceptance criteria

- A child that changes only `accent` resolves to the parent's `TokenSet` with that one change.
- Cycles of length 1, 2 and 3 each produce one notice and no hang.
- Editing the parent changes the child's look within one profile tick.
- A profile export of a child theme imports cleanly on a fresh data dir with the parent included.

## 5. Icon tokens
**Status: Implemented.** Stroke, scale and the custom set ship; custom icons are single-colour.

Built-in icons are Lucide SVGs in `crates/omgui-ui-kit/icons/`, embedded by `crates/omgui-ui-kit/src/icons.rs`. They are stroke icons (`stroke="currentColor" stroke-width="2"`), sized from a text role or a literal size, and tinted through `svg::Style`.

### Proposed keys

```toml
[icon]
stroke = 1.5        # stroke width, 0.5–4; default 2
scale = 1.1         # multiplies every icon size, 0.5–2; default 1
set = "custom"      # "lucide" (built-in) | "custom": use <id>/icons/<name>.svg where present
```

### Implementation sketch

- Replace the static `HANDLES` with a cache keyed by theme generation. On a theme change, rebuild the handles: rewrite the root `stroke-width` attribute in each SVG's bytes, or load `<id>/icons/<name>.svg` when `set = "custom"` and the file exists. Names are `Icon::NAMES` (`check`, `x`, `loader-circle`, …). Unknown file names produce one notice; missing ones fall back to Lucide.
- `sized()` multiplies by `icon.scale`. Call sites that pass literal sizes keep working.
- About 45 icons; rebuilding is a few hundred microseconds and only on theme change. New handle ids invalidate iced's raster cache once.
- Custom icons must be single-colour; the tint replaces their colours. Document that in `docs/themes.md`.

### Files touched

`kit/icons.rs`, `kit/theme/tokens.rs` (`IconSpec`), `kit/theme/user.rs` (`icons/` in folder themes, stamp), `crates/omgui-settings/src/app/profile/archive.rs` (bundle `icons/`), `docs/themes.md`.

### Risks

- Layouts sized around icons (icon buttons, tab headers) may shift at large `scale`; clamp to 0.5–2 and check the tile header height.
- Icons with fills rather than strokes ignore `stroke`.
- Icon licences in shared themes are the author's responsibility; note it in the docs.

### Acceptance criteria

- `icon.stroke = 1` visibly thins every built-in icon; no key means byte-identical SVGs to today.
- A folder theme with `icons/check.svg` and `set = "custom"` shows that check mark everywhere `Icon::Check` is used, and Lucide for the rest.
- `icon.scale = 1.5` scales icons without clipping in the tile header and composer.

## 6. Animation tokens and reduced motion
**Status: Implemented.** Also documented in [docs/accessibility.md](../accessibility.md).

The original proposal below describes the native UI. In Electron, spinners rotate continuously and the default `frame = 16` lets the shimmer follow display refresh. See [Motion](../themes.md#motion) for current theme settings.

The working indicator (`chat/composer/working.rs`) has fixed values: `CYCLE_MS = 1800`, `PHASES = 56`, `BAND = 3.0` graphemes, `SPINS = 2.0` turns per cycle, `FRAME = 90 ms` focused and `UNFOCUSED = 1 s`. Its shimmer uses `text.2`, `accent@muted` and `accent`; the spinner is `Icon::LoaderCircle` tinted `accent`. The tick subscription lives in `chat/composer/mod.rs` and the phase in `chat/mod.rs` (`Msg::Shimmer`).

### Proposed keys

```toml
[color]
"shimmer.base" = "text.2"     # resting label colour; follows text.2 until set
"shimmer.peak" = "accent"     # sweep highlight; follows accent until set
"shimmer.mid" = "accent@0.5"  # between the two; follows shimmer.peak at alpha.muted until set
loader = "accent"             # spinner colour; follows accent until set

[motion]
shimmer.cycle = 1800          # ms per sweep, 400–10000
shimmer.band = 3.0            # graphemes, 0.5–10
spinner.turns = 2.0           # turns per sweep, 0–8 (0 = no spin)
frame = 90                    # ms between frames while focused, 16–500
```

The colour roles use the existing fallback mechanism (`ColorRole::fallback`), like `syntax.*`. `shimmer.mid`'s default is `shimmer.peak` at `alpha.muted`, so `fallback` needs to return a `Paint` rather than a role. That brings the colour roles to 55 of the 64 the `explicit_colors` bitmask allows.

### Reduced motion

Reduced motion is a user preference, not part of a theme: an Appearance setting **Reduce motion** with `System` (default), `On` and `Off`.

- `System` reads the OS setting: Windows `SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION)`, macOS `accessibilityDisplayShouldReduceMotion`, GNOME `org.gnome.desktop.interface enable-animations`. Re-read when the window regains focus.
- When on, the shimmer draws in `shimmer.peak` without a sweep, the spinner is static, and the tick subscription stops. That also cuts idle CPU while a session runs.
- It overrides every `motion.*` key.
- It is the single switch for all motion: it also disables hover transitions and smooth scrolling added later — hover states apply instantly and scrolling jumps straight to the target position.

### Files touched

`chat/composer/working.rs` (constants become token reads), `chat/composer/mod.rs` (subscription interval and reduced-motion check), `chat/mod.rs` (`phase_at`), `kit/theme/mod.rs` (roles and fallbacks), `kit/theme/tokens.rs` (`MotionSpec`, `Paint` fallback), new `kit/motion.rs` (OS reduced-motion query, `cfg`-gated), `settings/appearance.rs` (**Reduce motion**), `docs/themes.md`, `docs/accessibility.md`.

### Risks

- A very short `frame` raises CPU use while a session runs; the 16 ms floor and the unfocused 1 s interval stay.
- Changing `shimmer.cycle` mid-sweep makes the phase jump once. Acceptable.

### Acceptance criteria

- With no new keys, the indicator looks and times exactly as today (the existing `working` tests pass unchanged).
- `motion.shimmer.cycle = 3600` halves the sweep speed; `color.loader` recolours only the spinner.
- With **Reduce motion** on, or the OS setting on and the app on `System`, the indicator is static and no shimmer ticks are scheduled (checked by asserting the subscription is empty).
- With **Reduce motion** on, hover transitions and smooth scrolling added later are skipped: hover state applies instantly and the scroll position lands immediately.

## Recorded decisions for #590

1. The [Windows Mica spike](#windows-mica-feasibility-result) ran without a visible backdrop change. Keep system backdrops gated and consider opacity independently (section 2).
2. Native captions stay the default; theme colours apply only when a theme opts in (section 3).
3. Ground keys are canonical under `[window.ground]`; the `[ground]` forms are accepted aliases (section 1).
4. **Reduce motion** is the single switch for all motion: it also disables hover transitions and smooth scrolling added later (section 6).

These decisions record the answers for #590, and the phase 6 implementation follows this document. Sections 1–6 are implemented as described above, with the caveats each section states.
