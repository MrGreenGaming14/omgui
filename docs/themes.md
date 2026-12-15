# Themes

A theme is a TOML file that sets colours, fonts, sizes, spacing and component styles. You only write the keys you want to change. Every other key keeps the value from the built-in theme you start from.

This page lists every key. The [worked example](#worked-example-outer-space) at the end is a complete theme you can copy.

The built-in light and dark themes use [Astryx Neutral](https://github.com/meta/astryx) colors, type, spacing and control shapes. They ship with Figtree for UI text; code and the terminal keep the platform monospace font. Custom themes and profile overrides still layer over the chosen base.

In Electron, open **Settings → Appearance**. Select a theme, inspect a token to see where its value comes from, or override it for the active profile. The workspace and detached tiles repaint in place; changes to a parent theme or its bundled assets do not require a restart. A window's **initial** size applies only when it opens, so changing a theme doesn't resize a window you're working in. Native caption colours and backdrop materials depend on the Windows version; Linux does not support Electron's whole-window opacity control.

Choose **Aurora Glass** for a dark workspace with frosted panes, cool highlights and a shared gradient behind the tiles. The window itself stays opaque. **Plain background** keeps the palette but removes the glass and gradient. Electron also uses solid surfaces when the system requests reduced transparency or forced colors, or when backdrop blur is unavailable.

## Where theme files live

Put themes in `<data>/themes/`. `<data>` is:

- `$XDG_DATA_HOME/omgui` when `XDG_DATA_HOME` is set to an absolute path,
- otherwise `~/.local/share/omgui` on every OS, including Windows and macOS (for example `C:\Users\you\.local\share\omgui`),
- `%APPDATA%\omgui` only when there is no home directory.

A theme is either a single file or a folder:

```
<data>/themes/
  outer-space.toml          # file form
  nebula/                   # folder form
    theme.toml
    fonts/
      Orbitron-Variable.ttf
```
The folder form lets a theme ship its own fonts. The app scans `.ttf`, `.otf` and `.ttc` files (any letter case) directly under `<id>/fonts/`. Refer to them by their family name, not their filename, and only distribute fonts whose licence permits it.

If a file and a folder have the same id, the file wins and the folder is skipped with a notice.

Ground images and custom icons live in the folder the same way fonts do:

```
<data>/themes/nebula/
  theme.toml
  images/
    nebula.jpg
  icons/
    check.svg
```

`window.ground.image` paths resolve inside `<id>/images/`; `set = "custom"` loads `<id>/icons/<name>.svg` where present. Custom icons must be single-colour: the theme's tint replaces their colours, so multi-colour artwork won't render as intended. Icon licences in shared themes are the author's responsibility, the same way as fonts.
### Theme id

The id is the file name without `.toml`, or the folder name. It may contain only lowercase ASCII letters, digits and `-`. The built-in ids `dark`, `light`, `system` and `omgui-aurora-glass` are reserved. Files with a bad id are skipped with a notice.

### Required and optional top-level keys

| Key | Required | Meaning |
| --- | --- | --- |
| `base` | yes | `"dark"` or `"light"`. The built-in theme whose values fill every key you don't set. |
| `extends` | no | Another *user* theme's id. Its values — starting from the built-in `base` at the root of the chain — fill every key you don't set. |
| `name` | no | The name shown in the theme list. Defaults to the id. |
A theme sets `base` or `extends`, never both; setting both is an error and the theme is skipped with a notice. `extends` can't name a built-in theme. A missing parent, a reference cycle (one notice naming each theme in it), or a chain deeper than 8 layers skips the theme with a notice. Editing a parent hot-reloads its children; deleting one breaks them, so the delete confirmation names them. Folder assets (fonts, images, icons) resolve relative to the theme that names them, and fonts from every theme in the chain load.

### Hot reload

The app checks the themes folder twice a second. Theme edits and newly added fonts apply without a restart. Mistakes show as a notice starting with `Theme:`; the rest of the theme still applies. If a named font family is unavailable, you get a notice and the renderer falls back. Loaded fonts remain in the app's font registry until it restarts, so restart to discard a removed or replaced font.

## How values are layered

Values apply in this order. Each layer overrides the one before it.

1. The built-in `dark` or `light` theme named by `base`.
2. Your theme file.
3. The profile's overrides: the edits you make in the **Appearance** tile. They use the same keys and are stored in `<data>/profiles/<profile>/profile.toml` under `[theme]`:

```toml
[theme]
name = "outer-space"       # the active theme id

[theme.color]
accent = "#ffb36b"         # overrides the theme's accent for this profile only
```

**Reset** next to a control in the Appearance tile removes that override, so the theme's value shows again.

Within one layer, fonts apply first, then `scale.*`, then plain values (hex colours and numbers), then references to other roles. So `accent = "ok"` copies the `ok` colour set in the same file, wherever it appears. A reference is resolved when its layer is applied: if a profile later overrides `ok`, an `accent = "ok"` in the theme file keeps the theme's `ok` colour.

## Value syntax

| Form | Example | Meaning |
| --- | --- | --- |
| `#rrggbb` | `"#9cc4ff"` | An opaque colour. |
| `#rrggbbaa` | `"#7cf2c41f"` | A colour with alpha (`00` transparent, `ff` opaque). |
| `[r, g, b, a]` | `[0.055, 0.051, 0.047, 0.6]` | Red, green, blue and alpha on a 0–1 scale. Resolved export uses this form when hex would round a channel. |
| role name | `"accent"` | The colour of another colour role. |
| `role@alpha-role` | `"accent@tint"` | That role's colour, its alpha multiplied by an [alpha](#alpha) value. |
| `role@number` | `"accent@0.25"` | That role's colour, its alpha multiplied by the number (0 to 1). |
| number | `14`, `12.5` | Sizes in logical pixels, factors, or alphas. |

`@` multiplies the existing alpha, so `"diff.added@0.5"` is half as opaque as `diff.added`.

TOML treats an unquoted dot as nesting, so `line.strong = "…"` under `[color]` means the same as `"line.strong" = "…"`. But TOML won't let one name be both a value and a table, so when you also set `line` (or `text` with `text.2`), quote the dotted names. Quoting them always is safest.

The same rule applies to top-level dotted keys: `line.height = 1.45` at the top of the file already defines the `line` table, so you can't also write a `[line]` section. Pick one form.

## Window

Settings for the window itself. They apply to the main window and every detached window.

| Key | Default | Range | Meaning |
| --- | --- | --- | --- |
| `opacity` | `1.0` | 0.3–1.0 | Whole-window opacity. On Windows this uses the layered-window API. |
| `backdrop` | `"none"` | `none`, `mica`, `mica-alt`, `acrylic`, `blur` | System backdrop preference. The current renderer draws no system backdrop and shows a notice. `opacity` still works independently on Windows. |
| `caption.bg` | `"system"` | colour value or `"system"` | Caption bar background on Windows 11. Some builds may ignore it (confirmed on build 26300). On Windows 10 an opted-in dark theme sets the dark caption mode instead. |
| `caption.fg` | `"system"` | colour value or `"system"` | Caption title colour (Windows 11 only). |
| `border` | `"system"` | colour value or `"system"` | Window border colour (Windows 11 only). |
| `glass` | `false` | `true` or `false` | In Electron, frost the panes and floating controls, tint surfaces and add soft light over the ground. Use opaque surface colours for the solid fallback. |
| `plain` | `false` | `true` or `false` | Plain background: ignore `window.ground`, `glass`, `opacity` and `backdrop`. Normally a profile override. |

For `caption.bg`, `caption.fg` and `border`, `system` keeps the native colour.

### Background

The ground is what sits behind every tile. Keys go under `[window.ground]`; `[ground]` is an accepted alias (per key, the canonical `window.ground` value wins; keys set in only one form combine). Draw order, bottom to top: `color.ground`, gradient, image, pattern, tint, then the tiles. When any `window.ground.*` key is set, the built-in `container.ground` background becomes transparent so the ground shows; a theme that sets no ground key renders exactly as today.

| Key | Default | Range | Meaning |
| --- | --- | --- | --- |
| `image` | — | path | An image behind the tiles, relative to the theme folder (`images/starfield.jpg` means `<theme folder>/images/starfield.jpg`). No `..` and no absolute paths. PNG, JPEG and WebP. Images larger than 3840 px on the long side are downscaled with a notice; files over 20 MB are refused. |
| `fit` | `"cover"` | `cover`, `contain`, `fill`, `tile`, `center` | How the image fits the window. |
| `align` | `"center"` | `center`, `top`, `bottom`, `left`, `right`, `top-left`, `top-right`, `bottom-left`, `bottom-right` | Alignment when the image doesn't fill. |
| `opacity` | `1.0` | 0–1 | Image opacity only. |
| `tint` | — | colour value | A colour drawn over the image and pattern; it is the contrast layer. |
| `attach` | `"window"` | `window`, `tile` | `window`: one background behind the whole window. `tile`: the ground repeats inside each tile. |
| `min_contrast` | `4.5` | 0 disables the check | WCAG AA contrast check of the composed ground against `text`. If it fails, a light or dark tint is raised and one notice is shown; if 4.5:1 is unreachable, the theme falls back to a plain background with a notice. |
| `angle` | — | degrees | Gradient angle; 0 = bottom to top. |
| `stops` | — | at least 2 | Gradient stops, evenly spaced, or `[["#000000", 0.0], ["#1a0b2e", 1.0]]` with explicit offsets. |
| `kind` | — | `dots`, `grid`, `stars` | Procedural pattern kind, drawn above the gradient and below the tint. |
| `color` | — | colour value | Pattern colour. |
| `spacing` | — | px, > 0 | Pattern spacing, multiplied by `scale.space`. |
| `size` | — | px, > 0 | Pattern element size. |
| `seed` | — | integer | Stars only: deterministic placement. |

## Icons

| Key | Default | Range | Meaning |
| --- | --- | --- | --- |
| `stroke` | unset (the SVG's own, 2) | 0.5–4 | Rewrites the `stroke-width` of every built-in stroke icon. |
| `scale` | `1` | 0.5–2 | Multiplies every icon size. |
| `set` | `"lucide"` | `lucide`, `custom` | `lucide`: the built-in set. `custom`: use `<theme folder>/icons/<name>.svg` where a file exists; missing names fall back to Lucide and unknown names get one notice. |

Custom icons must be single-colour: the theme's tint replaces their colours, and fill-based icons ignore `stroke`. Icons a theme bundles are the author's responsibility to licence, the same way as fonts.

## Chat

**Settings → Appearance → Thought stream** changes how Chat presents activity, not which harness or model runs. The choice applies to the current profile, including open chats. Select **Follow theme** to remove the override. To set a theme default:

```toml
[chat]
thought_stream = "omp"
```

| Value | Mode | What appears in Chat |
| --- | --- | --- |
| `"omgui"` | Native omgui (default) | Groups past activity and opens the latest tool preview. |
| `"omp"` | Show everything | Opens each tool call and shows the full reasoning text as it arrives. |
| `"codex"` | Codex | Starts thoughts and tools collapsed, including the latest call. Select a summary to inspect it. |
| `"claude"` | Claude | Hides routine thoughts and tools. A working word rotates during a turn, or stays still with reduced motion. Approvals, denials, failures and interruptions remain visible. |

Chat can only display what the harness shares. If it supplies tools but no reasoning, **Show everything** shows the tools without adding thought rows. Switching modes doesn't change the saved transcript.

## Motion

Spinners rotate continuously at the display's refresh rate. `spinner.turns` and `shimmer.cycle` control their speed. `frame` only affects the working text shimmer, not the spinner or composer glow. The **Reduce motion** preference overrides every key here (see [The Appearance tile](#the-appearance-tile)).

| Key | Default | Range | Meaning |
| --- | --- | --- | --- |
| `shimmer.cycle` | `1800` | 400–10000 | Milliseconds per shimmer sweep. |
| `shimmer.band` | `3.0` | 0.5–10 | Width of the shimmer band in graphemes. |
| `spinner.turns` | `2.0` | 0–8 | Turns per sweep; 0 = no spin. |
| `frame` | `16` | 16–500 | `16` follows the display refresh rate. Larger values set the approximate milliseconds between shimmer steps. |
## Colours

Set under `[color]`. Every role, with its built-in value:

| Key | Dark | Light | Used for |
| --- | --- | --- | --- |
| `ground` | `#262626` | `#ffffff` | Main workspace and transcript |
| `side` | `#1b1b1b` | `#f1f1f1` | Sidebars and tile headers |
| `card` | `#1b1b1b` | `#ffffff` | Cards and popups |
| `raised` | `#1b1b1b` | `#f1f1f1` | Muted panels and message bubbles |
| `hover` | `#ffffff0d` | `#0000000d` | Hover overlay |
| `pressed` | `#ffffff1a` | `#0000001a` | Pressed overlay |
| `selected` | `#474747` | `#d4d4d4` | Selected rows and tabs |
| `line` | `#ffffff1a` | `#00000014` | Subtle separators and card borders |
| `line.strong` | `#525252` | `#d4d4d4` | Popup borders and tracks |
| `line.control` | `#777777` | `#848484` | Control outlines and scrollbar thumbs |
| `text` | `#ffffff` | `#000000` | Main text |
| `text.2` | `#9e9e9e` | `#474747` | Secondary text |
| `text.3` | `#9e9e9e` | `#6a6a6a` | Faint text and hints |
| `text.disabled` | `#525252` | `#919191` | Disabled control text |
| `accent` | `#f1f1f1` | `#1b1b1b` | Primary buttons, checked controls and filled tracks |
| `on.accent` | `#111111` | `#ffffff` | Text and icons on accent fills |
| `focus` | `#6d9cfe` | `#0074e2` | Focus outlines |
| `info` | `#a1caff` | `#0067ce` | Links and informational foregrounds |
| `ok` | `#90ca90` | `#2f7d33` | Success foreground |
| `warn` | `#eec448` | `#836700` | Warning foreground |
| `warn.fill` | `#e2b6233d` | `#fae19e` | Warning banner fill |
| `on.warn.fill` | `#eec448` | `#4b3900` | Text and icons on warning banners |
| `danger` | `#ffaea7` | `#c0262c` | Error foreground |
| `danger.fill` | `#ff98903d` | `#ffc4be` | Destructive button and error fill |
| `on.danger.fill` | `#ffaea7` | `#76000c` | Text and icons on danger fills |
| `diff.added` | `#90ca903d` × 25% opacity | `#bce0bb` × 25% opacity | Added diff lines |
| `diff.removed` | `#ff98903d` × 25% opacity | `#ffc4be` × 25% opacity | Removed diff lines |
| `cursor.ring` | `#6d9cfe` | `#0074e2` | Terminal cursor and surface pointer ring |
| `scrim` | `#000000cc` | `#00000080` | Dim layer behind dialogs |
| `shadow` | `#0000004d` | `#0000001a` | Popup shadow |
| `term.0` | `#111111` | `#000000` | Terminal black |
| `term.1` | `#ff705d` | `#8a0011` | Terminal red |
| `term.2` | `#a4d6a3` | `#0b5615` | Terminal green |
| `term.3` | `#eec448` | `#584400` | Terminal yellow |
| `term.4` | `#6d9cfe` | `#00458c` | Terminal blue |
| `term.5` | `#d885eb` | `#6b187c` | Terminal magenta |
| `term.6` | `#90d7c8` | `#005348` | Terminal cyan |
| `term.7` | `#d4d4d4` | `#d4d4d4` | Terminal white |
| `term.8` | `#777777` | `#848484` | Terminal bright black |
| `term.9` | `#ffaea7` | `#c0262c` | Terminal bright red |
| `term.10` | `#90ca90` | `#2f7d33` | Terminal bright green |
| `term.11` | `#ffce2f` | `#836700` | Terminal bright yellow |
| `term.12` | `#a1caff` | `#0067ce` | Terminal bright blue |
| `term.13` | `#eaacf8` | `#5c0e6c` | Terminal bright magenta |
| `term.14` | `#85d5e9` | `#004351` | Terminal bright cyan |
| `term.15` | `#ffffff` | `#ffffff` | Terminal bright white |
| `mention` | `#a1caff` | `#0067ce` | `@` mentions |
| `chip.1` | `#ffb37e` | `#622700` | First image chip |
| `chip.2` | `#a1caff` | `#003978` | Second image chip |
| `chip.3` | `#eaacf8` | `#5c0e6c` | Third image chip |
| `chip.4` | `#90ca90` | `#00490b` | Fourth image chip |
| `chip.5` | `#ffa9ca` | `#70003f` | Fifth image chip (then the colors repeat) |
| `effort.handle` | `#f1f1f1` | `#1b1b1b` | Slider knob fill |
| `shimmer.base` | `#9e9e9e` | `#474747` | Resting working-indicator colour; follows `text.2` |
| `shimmer.peak` | `#f1f1f1` | `#1b1b1b` | Sweep highlight; follows `accent` |
| `shimmer.mid` | `shimmer.peak@muted` | `shimmer.peak@muted` | Band between the base and the peak |
| `loader` | `#f1f1f1` | `#1b1b1b` | Spinner; follows `accent` |
| `done` | `#90ca90` | `#2f7d33` | Finished work in the sidebar; follows `ok` until set |

### Syntax colours

Chat code blocks and the editor tile start with Astryx Neutral's syntax palette. If a theme overrides a linked role, syntax follows it unless the syntax role itself is set.

| Key | Linked role | Dark | Light |
| --- | --- | --- | --- |
| `syntax.comment` | `text.3` | `#b9b9b9` | `#525252` |
| `syntax.variable` | `term.1` | `#e2e2e2` | `#111111` |
| `syntax.string` | `term.2` | `#a4d6a3` | `#0b5615` |
| `syntax.type` | `term.3` | `#efa8ff` | `#6b187c` |
| `syntax.function` | `term.4` | `#a1caff` | `#00458c` |
| `syntax.keyword` | `term.5` | `#efa8ff` | `#6b187c` |
| `syntax.support` | `term.6` | `#90d7c8` | `#005348` |
| `syntax.constant` | `warn` | `#ffb37e` | `#733100` |
| `syntax.number` | `warn` | `#ffb37e` | `#733100` |

Use `loader-circle.svg` and `circle-check.svg` in a custom icon set to restyle the working and finished indicators.

## Text sizes

Set under `[text]`, in logical pixels. Each is multiplied by `scale.text`.

| Key | Dark default | Used for |
| --- | --- | --- |
| `title` | `20` | Window and page titles |
| `heading` | `17` | Section headings |
| `body` | `14` | Chat and most text |
| `label` | `14` | Buttons, field labels |
| `caption` | `12` | Hints and small print |
| `mono` | `12` | Code, terminal, diffs |

The light theme uses the same sizes, fonts, spacing, radii, alphas and layout.

## Fonts

Set under `[font]`. Each text role can have its own font:

| Key | Dark default | Applies to |
| --- | --- | --- |
| `ui` | `"Figtree"` | Every role except `mono`. Applied before the role keys below, so a role key wins. |
| `title` | Figtree Semibold | Title text |
| `heading` | Figtree Bold | Headings |
| `body` | Figtree Regular | Body text |
| `label` | Figtree Medium | Labels |
| `caption` | Figtree Regular | Hints and small print |
| `mono` | `"default"` | Code, terminal, diffs |

`"default"` is the app's default sans-serif font for UI roles and the system monospace font for `mono`.

A font is either a family name or a table:

```toml
[font]
ui = "Bahnschrift"                  # family name only
mono = "Cascadia Mono"

[font.heading]                      # table form
family = "Bahnschrift"
weight = "semibold"
style = "normal"
stretch = "condensed"
```

| Table field | Allowed values |
| --- | --- |
| `family` | Any installed or theme-bundled family name, or `"default"` |
| `weight` | `thin`, `extralight`, `light`, `normal` (or `regular`), `medium`, `semibold`, `bold`, `extrabold`, `black`, or a number from `100` to `900` |
| `style` | `normal`, `italic`, `oblique` |
| `stretch` | `ultracondensed`, `extracondensed`, `condensed`, `semicondensed`, `normal`, `semiexpanded`, `expanded`, `extraexpanded`, `ultraexpanded` |

Fields you leave out keep their current value, so `[font.heading]` with only `weight = "semibold"` keeps the `font.ui` family. Weight numbers round to the nearest hundred. A bad value is reported and skipped. A family that isn't installed or bundled gets a notice and falls back to the default font. `font.ui` takes the table form too.

Letter spacing and text transforms are not configurable.

## Scale and line height

| Key | Dark default | Range | Meaning |
| --- | --- | --- | --- |
| `scale.text` | `1.0` | 0.5–3.0 | Multiplies every text size |
| `scale.space` | `1.0` | 0.5–3.0 | Multiplies every spacing value and recipe padding |
| `line.height` | `1.4286` | Line height of widget text, relative to the text size |
| `line.prose` | `1.6` | 0.8–3.0 | Line height of chat messages |
| `line.terminal` | `1.25` | 0.8–3.0 | Line height of terminal rows |
| `line.code` | `1.0` | 0.8–3.0 | Line height of diff and code rows |

Write them as a table or as dotted keys, not both (see [Value syntax](#value-syntax)):

```toml
[scale]
text = 1.0
space = 1.1

[line]
height = 1.45
prose = 1.7
```

Under `[scale]` the keys are `text` and `space`. Under `[line]` they are `height`, `prose`, `terminal` and `code`. You can also use `line.height.prose`, `line.height.terminal` and `line.height.code`. If you set `height` in the same file, quote the dotted suffix: for example, `line."height.prose" = 1.7`.

## Space

Set under `[space]`, in logical pixels. Each is multiplied by `scale.space`.

| Key | Dark default | Typical use |
| --- | --- | --- |
| `xs` | `4` | Gaps inside small controls |
| `s` | `8` | Gaps between related items |
| `m` | `12` | Padding inside cards and sections |
| `l` | `16` | Gaps between sections |
| `xl` | `24` | Large gaps |
| `gutter` | `24` | Side margins of the chat transcript |

## Radius

Set under `[radius]`, in logical pixels.

| Key | Dark default | Used for |
| --- | --- | --- |
| `pill` | `6` | Scrollbar thumbs and compact inline labels |
| `chip` | `6` | Checkboxes, tooltips and flat buttons |
| `row` | `10` | Buttons, inputs, rows and tabs |
| `card` | `12` | Cards, popups and raised panels |
| `dot` | `9999` | Fully rounded shapes, limited by actual widget size |
| `composer` | `28` | Composer frame |

Recipes refer to these by name (`radius = "card"`), not by number.

## Alpha

Set under `[alpha]`, from 0 to 1. Use them in colour values as `role@<name>`.

| Key | Dark default | Used for |
| --- | --- | --- |
| `muted` | `0.55` | Muted icons and the working-indicator shimmer |
| `disabled` | `0.4` | Disabled controls |
| `tint` | `0.35` | Selections and tinted highlights |
| `hover` | `0.9` | Hovered filled buttons |

## Layout

Set under `[layout]`, in logical pixels. These are not scaled.

| Key | Dark default | Meaning |
| --- | --- | --- |
| `composer.width` | `700` | Maximum width of the composer and transcript column |
| `nav.width` | `272` | Width of navigation lists |
| `activity.width` / `activity.icon.width` | `80` / `48` | Vertical activity bar with labels / icons only |
| `list.width` | `380` | Width or height of list controls and editors |
| `popup.width` | `520` | Width of popups like the command palette and model picker |
| `content.width` | `760` | Maximum width of forms and content pages |
| `label.column` | `160` | Width of the label column in forms |
| `composer.inset` | `190` | Space kept clear below the transcript until the floating composer, including any todo panel, is measured |
| `main.width` | `1440` | Initial width of the main window |
| `main.height` | `900` | Initial height of the main window |
| `window.width` | `900` | Width of the settings and config overlays |
| `window.height` | `640` | Height of the settings and config overlays |
| `dialog.width` | `660` | Width of dialogs |
| `detach.width` | `640` | Initial width of a detached window |
| `detach.height` | `560` | Initial height of a detached window |
| `tall.height` | `780` | Height of tall popups and detached surfaces |
| `min.width` | `360` | Minimum window width |
| `min.height` | `280` | Minimum window height |
| `bar.height` | `52` | Height of the top bar and custom bars |
| `scrollbar.width` | `6` | Width of the transcript and tab-strip scrollbars, 2–24 |
| `todos.height` | `128` | Maximum height of the expanded todo list, excluding its header |
| `tile.bar.height` | `32` | Minimum tile tab strip height; larger labels or controls get the space they need |

## Style recipes

Recipes style one part of one component in one state. The path is:

```
style.<component>.<part>.<state>.<field>
```

For example:

```toml
[style.button.secondary.hover]
bg = "accent@0.08"
border = "accent@0.5"
fg = "accent"

[style.input.field.focused]
border = "accent"
```

For the main field of an input, editor or pick list, you can omit `field`: `style.input.base.bg` means `style.input.field.base.bg`.

### States

| State | When |
| --- | --- |
| `base` | Always. Other states start from `base` and change only the fields they set. |
| `hover` | The pointer is over it. |
| `pressed` | Being pressed or dragged. Falls back to `hover` when not set. |
| `selected` | The selected row or tab; a checked checkbox. |
| `selected_hover` | A selected row or tab under the pointer. Use this for a hover fill that should replace the selected fill. |
| `disabled` | Can't be used right now. |
| `focused` | A text input or focusable control has keyboard focus; a pick list is open. |

Selection and interaction can coexist. For example, a hovered selected row keeps its selected fill but can gain a border from `hover`. If both states set the same field, `selected` wins; `selected_hover` can override both. Disabled controls don't show hover or press feedback. Containers and meters use `base`.

### Fields

| Field | Value | Meaning |
| --- | --- | --- |
| `bg` | colour | Background |
| `fg` | colour | Text or icon colour |
| `border` | colour | Border colour. Setting it gives a 1 px border unless `border_width` says otherwise. |
| `border_width` or `border.width` | number ≥ 0 | Border width in pixels. Quote `"border.width"` if you set it alongside `border` in the same table. |
| `radius` | radius name | Corner radius: `pill`, `chip`, `row`, `card` or `dot` |
| `shadow` | colour | Shadow colour. No shadow unless set. |
| `shadow_x` | number | Horizontal shadow offset in pixels (may be negative). Default 0. |
| `shadow_y` | number | Vertical shadow offset in pixels (may be negative). Default 0. |
| `shadow_blur` | number ≥ 0 | Shadow blur radius in pixels. Default 0. |
| `padding` | number ≥ 0 | Set both padding axes to the same value. |
| `padding_x` | number ≥ 0 | Left and right inner padding in pixels, multiplied by `scale.space`. Replaces the widget's own padding. |
| `padding_y` | number ≥ 0 | Top and bottom inner padding in pixels, multiplied by `scale.space`. |

Colour fields take any form from [Value syntax](#value-syntax); recipe backgrounds are solid colours. Shadows apply to buttons and containers. Padding comes from the base state and is used by shared button, container, input, editor and pick-list widgets. Fields the widget cannot draw are ignored.

### Shape the control, not the window

The Directory sidebar's full-width **New session** button uses inverse colours by default: white in Astryx dark and black in Astryx light. Customize its fill and the foreground shared by the label, shortcut and plus icon with `button.new_session`. The Compact sidebar uses `button.accent`.

Use `tile.tab` for the tile header without changing tabs in forms and pickers. A `cut` removes a triangle from a corner of the control's fill. It is measured from the control's own bounds, so no background image or fixed screen coordinates are needed.

```toml
[style.button.new_session.base]
bg = "accent"
fg = "on.accent"
cut.bottom_right = 12
padding_x = 16
padding_y = 8

[style.button.new_session.hover]
bg = "accent@hover"

[style.button.new_session.pressed]
bg = "accent@0.8"

[style.tile.tab.selected]
bg = "selected"
fg = "accent"
cut.bottom_right = 6

[style.sidebar.list.base]
rail.color = "accent"
rail.width = 1
rail.gap = 8
```

`sidebar.list` owns the scrollable list viewport. Its rail gets a gutter between Search and the footer and does not scroll over row labels. Set `rail.color` to enable it; `rail.width` (default 1) controls the stroke and `rail.gap` (default 0) adds clearance. A width of 0 hides it.

`cut.top_left`, `cut.top_right`, `cut.bottom_left`, and `cut.bottom_right` are logical pixels. They apply only to the New session button and tile tabs. With a cut, unspecified corners are square. Without cuts, the normal radius applies. The rectangular click target does not shrink.

Use `icons/chat.svg` in a custom icon set to change the Chat glyph without changing the model picker's sparkle. Without that file, Chat keeps the sparkle fallback.

### Components and parts

Each table lists the built-in recipe. "—" means not set.

#### Buttons

| Part | Base | Other states |
| --- | --- | --- |
| `button.primary` | bg `accent`, fg `on.accent`, radius `row` | hover bg `accent@hover`; pressed bg `accent@0.8`; disabled bg `hover`, fg `text.disabled` |
| `button.accent` | bg `accent`, fg `on.accent`, radius `row` | same defaults as primary, independently overridable |
| `button.new_session` | bg `text`, fg `side`, radius `row` | hover bg `text@hover`; pressed bg `text@0.8`; focused border `focus`; disabled bg `hover`, fg `text.disabled` |
| `button.danger` | bg `danger.fill`, fg `on.danger.fill`, radius `row` | hover bg `danger.fill@hover`; pressed bg `danger.fill@0.8`; disabled bg `hover`, fg `text.disabled` |
| `button.secondary` | fg `text`, border `line.control`, radius `row` | hover bg `hover`; pressed bg `pressed`; disabled fg `text.disabled` |
| `button.ghost` | fg `text.2`, radius `row` | hover bg `hover`, fg `text`; disabled fg `text.disabled` |
| `button.row` | fg `text`, radius `row` | hover bg `hover`; pressed bg `pressed`; selected bg `selected`; disabled fg `text.disabled` |
| `button.activity` | Inherits `button.row` | Activity bar controls; override without changing other rows |
| `button.tab` | fg `text.2`, radius `row` | hover bg `hover`, fg `text`; selected bg `selected`, fg `text` |
| `button.flat` | fg `text`, radius `chip` | — |

For buttons, `bg` is the fill, `fg` the label and icon, and padding the space around the label.

#### Containers

| Part | Base |
| --- | --- |
| `container.ground` | bg `ground`, fg `text` |
| `container.side` | bg `side`, fg `text` |
| `container.activity` | Inherits `container.side` | Background, border and padding of the activity bar only |
| `container.card` | bg `card`, fg `text`, border `line`, radius `card` |
| `container.attention` | bg `card`, fg `text`, border `focus`, radius `card` |
| `container.raised` | bg `raised`, fg `text`, border `line`, radius `card` |
| `container.composer` | bg `card`, fg `text`, border `line.control`, radius `composer` |
| `container.warning` | bg `warn.fill`, fg `on.warn.fill`, radius `row` |
| `container.popup` | bg `card`, fg `text`, border `line.strong`, radius `card`, shadow `shadow`, shadow_y `4`, shadow_blur `12` |
| `container.tooltip` | bg `raised`, fg `text`, border `line.strong`, radius `chip` |
| `container.well` | bg `ground`, fg `text`, border `line.strong`, radius `chip` |
| `container.error` | bg `danger.fill`, fg `on.danger.fill`, radius `row` |
| `container.badge` | fg `text.3` |
| `container.scrim` | bg `scrim` |

`ground` is the window background, `side` the sidebars and headers, `card` grouped content, `attention` a card that needs a look, `raised` panels above the ground, `popup` menus and pickers, `tooltip` tooltips, `well` sunken areas like code blocks, `error` error boxes, `badge` small labels, and `scrim` the dim layer behind dialogs.

#### Inputs and controls

| Part | Base | Other states | What the fields mean |
| --- | --- | --- | --- |
| `input.field` | bg `ground`, fg `text`, border `line.control`, radius `row` | hover border `text.3`; focused border `focus`; disabled bg `raised`, fg `text.disabled`, border `line` | Text inputs. `bg` fill, `fg` typed text, `border` outline. |
| `input.bare` | Inherits `input.field`; transparent with no border by default | — | Text input in the command palette. |
| `editor.field` | Inherits `input.field` | Inherits focus; no default hover change | Multiline editors. These fields can style editors independently of text inputs. |
| `editor.bare` | Inherits `editor.field`; transparent with no border by default | — | Chat composer. |
| `pick.field` | Same defaults as `input.field` | `focused` is the open state | Drop-downs. |
| `check.box` | fg `on.accent`, border `line.control`, radius `chip` | hover border `focus`; selected bg and border `accent` | Checkboxes. `bg` box fill, `fg` check mark, `selected` is checked. |
| `slider.rail` | bg `line.strong`, fg `accent` | — | `bg` is the empty part; `fg` the filled part. |
| `slider.handle` | bg `effort.handle` | hover border `focus` | Slider knob fill and outline. `radius` sets the corner radius; `dot` stays round and `0` gives a square. |
| `scrollbar.scroller` | bg `line.control`, radius `pill` | hover bg `text.3` (also used while dragging) | Scrollbar thumbs. |
| `scrollbar.rail` | No track drawn | Follows the thumb's state | Scrollbar tracks behind the thumb. `bg` is the track fill; `border` outlines it. |
| `progress.track` | bg `line.strong`, radius `pill` | — | Audio progress track. |
| `progress.fill` | bg `text.2`, radius `pill` | — | Audio progress fill. |
| `meter.track` | bg `line.strong`, radius `dot` | — | Background of status meters. |
| `meter.fill` | bg `accent`, radius `dot` | — | The filled part below 50% full. |
| `meter.warn` | bg `warn`, radius `dot` | — | The filled part from 50% full. |
| `meter.danger` | bg `danger`, radius `dot` | — | The filled part from 80% full. |

## The Appearance tile

The **Appearance** tile shows the active theme's values and lets you override them for the current profile.

- **Theme** switches the active theme.
- **[Thought stream](#chat)** sets the level of activity detail in Chat for this profile.
- **Appearance gallery** previews controls with sample content, without editing sessions or changing the profile. Try a narrow pane or larger sample text before saving a theme.
- **Theme inspector** shows the resolved fields of a component recipe and where they came from. Use it to distinguish a theme value from one overridden by the profile.
- **UI font**, **Mono font**, **Text size**, **Spacing** and **Line height** show the value in effect. **From theme** identifies a value supplied by the active theme rather than a profile override.
- In a font picker, **Default** selects the app's fallback font, and **Reset** removes the override. **Rescan** refreshes bundled fonts; restart the app to pick up new system-installed fonts.
- **Advanced** edits text sizes and spacing one role at a time.
- **Colors** has one row per colour role, labelled with the role name.
- **Save as theme…** writes a new theme from the active theme plus your overrides, switches to it, and clears the overrides it copied. Colour, radius, alpha, style and thought stream overrides are always included. **Include fonts and sizing** (on by default) also moves profile overrides for `font`, `text`, `space`, `scale`, `layout` and `line` into the theme. Turn it off to leave these overrides in the profile. Values and bundled fonts already in the active theme are copied either way. **Extend the current theme** writes `extends = "<active user theme id>"` plus only your moved overrides, and is available when the active theme is a user theme.
- **Export resolved theme** writes a new theme with the current values, including profile overrides and any bundled theme fonts. It leaves the active theme and profile unchanged. You can also run it from the command palette.
- **Your themes** lists user themes, with **Delete**. Deleting a folder theme removes its folder and fonts. Children are listed as extending their parent, and the delete confirmation names a theme's children so you know what breaks.
- **Plain background** turns off glass, the ground image, gradient, pattern, window opacity and backdrop for the current profile, without editing the theme.
- **Reduce motion** controls animation: **System** (default) follows the OS setting, **On** disables shimmer sweeps, spinner spin, hover transitions and smooth scrolling, **Off** always animates. It is an app setting, not part of a theme, and overrides every `motion.*` key.

## Sharing a theme

- Copy the theme file, or the whole theme folder, into another machine's `<data>/themes/`.
- Or export a profile: **Profiles… → Export…** bundles the active theme and every theme in its `extends` chain — with fonts, images and icons — in an `.omgui-profile` file. **Import…** installs them preserving the chain's references, and never overwrites a different existing theme; when an id would collide, import picks a new id and rewrites `extends` references and the profile's theme reference to match. Bundled fonts land in the imported profile's `fonts/` folder; each theme's images and icons land in its own folder. If two different fonts have the same filename, the theme's font gets a different filename, not a different family.

Fonts that the theme names but doesn't bundle must be installed on the other machine. Use the folder form to ship them.

## Worked example: Outer Space

A pitch-black theme with starlight text, one font per role and its own recipes. Save it as `<data>/themes/outer-space.toml`.

```toml
# Outer Space: pitch-black void, starlight text, star-class status colours.
name = "Outer Space"
base = "dark"

[line]
height = 1.45               # widget text
prose = 1.7                 # chat messages get a little more air
terminal = 1.25
code = 1.1

[font]
ui = "Bahnschrift"          # DIN-style signage for everything but mono
mono = "Cascadia Mono"

[font.title]                # telemetry readout for titles
family = "OCR A Extended"

[font.heading]
family = "Bahnschrift"
weight = "semibold"
stretch = "condensed"

[font.caption]
family = "Bahnschrift"
weight = "light"

[scale]
text = 1.0
space = 1.1                 # a little more vacuum between things

[text]
title = 22
heading = 15
body = 14
label = 12.5
caption = 11
mono = 12.5

[space]
xs = 4
s = 8
m = 12
l = 18
xl = 28
gutter = 32

[radius]                    # hard-edged panels, round stars
pill = 99
chip = 2
row = 2
card = 3
dot = 99

[alpha]
muted = 0.5
disabled = 0.3
tint = 0.22
hover = 0.85

[color]
# The void
ground = "#000000"
side = "#000000"
card = "#04050a"
raised = "#080a14"
hover = "#0c1022"
selected = "#121a3a"
line = "#11152a"
"line.strong" = "#262e52"

# Stars: first, second, third magnitude
text = "#f3f6ff"
"text.2" = "#a7b2d8"
"text.3" = "#5a6488"

# Blue-giant accent
accent = "#9cc4ff"
"on.accent" = "#000000"
"cursor.ring" = "accent"

# Stellar classes for status
ok = "#7cf2c4"              # aurora
warn = "#ffd27a"            # G-type sun
danger = "#ff6f7d"          # red giant
"diff.added" = "#7cf2c41f"
"diff.removed" = "#ff6f7d1f"

scrim = "#000000d9"
shadow = "#5b7dff2e"        # faint blue halo instead of a drop shadow

# Composer
mention = "#c49bff"         # nebula violet
"chip.1" = "#ffd27a"
"chip.2" = "#9cc4ff"
"chip.3" = "#c49bff"
"chip.4" = "#7cf2c4"
"chip.5" = "#ff9aa5"

# Terminal: black, then star and nebula hues, then brighter versions
"term.0" = "#0a0c16"
"term.1" = "#ff6f7d"
"term.2" = "#7cf2c4"
"term.3" = "#ffd27a"
"term.4" = "#7aa2ff"
"term.5" = "#c49bff"
"term.6" = "#6fe3ff"
"term.7" = "#c9d2ee"
"term.8" = "#3a4266"
"term.9" = "#ff9aa5"
"term.10" = "#a8ffe0"
"term.11" = "#ffe4a8"
"term.12" = "#a9c2ff"
"term.13" = "#dcc4ff"
"term.14" = "#a6efff"
"term.15" = "#ffffff"

# Code: the other syntax colours follow the terminal palette above
"syntax.comment" = "#4a5478"
"syntax.keyword" = "#9cc4ff"
"shimmer.base" = "text.2"
"shimmer.peak" = "accent"
"shimmer.mid" = "accent@0.5"
loader = "accent"
done = "ok"

# Window and ground
[window]
opacity = 1.0
backdrop = "none"
caption.bg = "side"
caption.fg = "text"
border = "line"

[window.ground.gradient]
angle = 160
stops = ["#000000", "#0a0f2a99", "#1a0b2e"]

[window.ground.pattern]
kind = "stars"
color = "text@0.08"
spacing = 32
size = 1.5
seed = 7

# Icons and motion
[icon]
stroke = 1.5
scale = 1.1

[motion]
shimmer.cycle = 1800
shimmer.band = 3.0
spinner.turns = 2.0
frame = 16

# Buttons
[style.button.primary.base]
bg = "text"
fg = "ground"
[style.button.primary.hover]
bg = "accent"

[style.button.accent.base]
bg = "accent@0.14"
fg = "accent"
border = "accent@0.6"

[style.button.secondary.base]
border = "line.strong"
fg = "text"
[style.button.secondary.hover]
bg = "accent@0.08"
border = "accent@0.5"
fg = "accent"

[style.button.ghost.hover]
bg = "accent@0.08"
fg = "accent"

[style.button.tab.base]
fg = "text.3"
[style.button.tab.hover]
bg = "hover"
fg = "text.2"
[style.button.tab.selected]
bg = "accent@0.1"
fg = "text"
border = "accent@0.45"

[style.button.row.selected]
bg = "accent@0.1"
fg = "text"

# Containers
[style.container.card.base]
border = "line"
[style.container.popup.base]
bg = "raised"
border = "accent@0.35"      # glowing edge on floating panels
shadow = "shadow"
shadow_y = 0
shadow_blur = 32
[style.container.tooltip.base]
bg = "#000000"
border = "accent@0.4"
fg = "text"
[style.container.well.base]
bg = "#000000"
border = "line.strong"

# Inputs and controls
[style.input.field.base]
bg = "card"
[style.input.field.focused]
border = "accent"

[style.check.box.hover]
border = "accent@0.6"

[style.slider.rail.base]
bg = "line"
fg = "accent"
[style.slider.handle.base]
bg = "text"
border = "accent"
border_width = 2

[style.scrollbar.scroller.base]
bg = "line.strong"
[style.scrollbar.scroller.hover]
bg = "accent@0.6"

[style.meter.fill.base]
bg = "accent"
```

## All keys

Every key a theme can set, as a full dotted path. Recipes are listed at the component and part level; append `.<state>.<field>`.

Top level: `name`, `base`, `extends`.

Colours: `color.ground`, `color.side`, `color.card`, `color.raised`, `color.hover`, `color.selected`, `color.line`, `color.line.strong`, `color.text`, `color.text.2`, `color.text.3`, `color.accent`, `color.on.accent`, `color.ok`, `color.warn`, `color.danger`, `color.diff.added`, `color.diff.removed`, `color.cursor.ring`, `color.scrim`, `color.shadow`, `color.term.0`, `color.term.1`, `color.term.2`, `color.term.3`, `color.term.4`, `color.term.5`, `color.term.6`, `color.term.7`, `color.term.8`, `color.term.9`, `color.term.10`, `color.term.11`, `color.term.12`, `color.term.13`, `color.term.14`, `color.term.15`, `color.mention`, `color.chip.1`, `color.chip.2`, `color.chip.3`, `color.chip.4`, `color.chip.5`, `color.effort.handle`, `color.syntax.comment`, `color.syntax.variable`, `color.syntax.string`, `color.syntax.type`, `color.syntax.function`, `color.syntax.keyword`, `color.syntax.support`, `color.syntax.constant`, `color.syntax.number`, `color.shimmer.base`, `color.shimmer.peak`, `color.shimmer.mid`, `color.loader`, `color.done`.

Additional colours: `color.pressed`, `color.line.control`, `color.text.disabled`, `color.focus`, `color.info`, `color.danger.fill`, `color.on.danger.fill`, `color.warn.fill`, `color.on.warn.fill`.

Text sizes: `text.title`, `text.heading`, `text.body`, `text.label`, `text.caption`, `text.mono`.

Fonts: `font.ui`, `font.title`, `font.heading`, `font.body`, `font.label`, `font.caption`, `font.mono`. Each also takes `.family`, `.weight`, `.style` and `.stretch`, for example `font.heading.weight`.

Scale and line height: `scale.text`, `scale.space`, `line.height`, `line.prose`, `line.terminal`, `line.code`. Equivalent spellings: `line.height.prose`, `line.height.terminal`, `line.height.code`.

Space: `space.xs`, `space.s`, `space.m`, `space.l`, `space.xl`, `space.gutter`.

Radius: `radius.pill`, `radius.chip`, `radius.row`, `radius.card`, `radius.dot`, `radius.composer`.

Alpha: `alpha.muted`, `alpha.disabled`, `alpha.tint`, `alpha.hover`.

Layout: `layout.composer.width`, `layout.nav.width`, `layout.list.width`, `layout.popup.width`, `layout.content.width`, `layout.label.column`, `layout.composer.inset`, `layout.main.width`, `layout.main.height`, `layout.window.width`, `layout.window.height`, `layout.dialog.width`, `layout.detach.width`, `layout.detach.height`, `layout.tall.height`, `layout.min.width`, `layout.min.height`, `layout.bar.height`, `layout.scrollbar.width`, `layout.todos.height`.
Window: `window.opacity`, `window.backdrop`, `window.caption.bg`, `window.caption.fg`, `window.border`, `window.glass`, `window.plain`.

Ground (aliases `ground.*` accepted per key): `window.ground.image`, `window.ground.fit`, `window.ground.align`, `window.ground.opacity`, `window.ground.tint`, `window.ground.attach`, `window.ground.min_contrast`, `window.ground.gradient.angle`, `window.ground.gradient.stops`, `window.ground.pattern.kind`, `window.ground.pattern.color`, `window.ground.pattern.spacing`, `window.ground.pattern.size`, `window.ground.pattern.seed`.

Icons: `icon.stroke`, `icon.scale`, `icon.set`.

Motion: `motion.shimmer.cycle`, `motion.shimmer.band`, `motion.spinner.turns`, `motion.frame`.

Recipes: `style.button.primary`, `style.button.accent`, `style.button.danger`, `style.button.secondary`, `style.button.ghost`, `style.button.row`, `style.button.tab`, `style.button.flat`, `style.container.ground`, `style.container.side`, `style.container.card`, `style.container.attention`, `style.container.raised`, `style.container.popup`, `style.container.tooltip`, `style.container.well`, `style.container.error`, `style.container.badge`, `style.container.scrim`, `style.input.field`, `style.input.bare`, `style.editor.field`, `style.editor.bare`, `style.pick.field`, `style.check.box`, `style.slider.rail`, `style.slider.handle`, `style.scrollbar.scroller`, `style.scrollbar.rail`, `style.progress.track`, `style.progress.fill`, `style.meter.track`, `style.meter.fill`, `style.meter.warn`, `style.meter.danger`.

Component-specific recipes: `style.button.new_session`, `style.tile.tab`, `style.sidebar.list`, `style.container.composer`, `style.container.warning`.

Recipe states: `base`, `hover`, `pressed`, `selected`, `selected_hover`, `disabled`, `focused`.

Recipe fields: `bg`, `fg`, `border`, `border_width`, `border.width`, `radius`, `shadow`, `shadow_x`, `shadow_y`, `shadow_blur`, `padding`, `padding_x`, `padding_y`.

New session and tile tab geometry: `cut.top_left`, `cut.top_right`, `cut.bottom_left`, `cut.bottom_right`. List viewport decoration: `rail.color`, `rail.width`, `rail.gap`.

## Updating the built-in theme

From the repository root, run `npm ci --ignore-scripts` and `npm run theme:generate` to update the Rust defaults from the locked Astryx packages. `npm run theme:check` checks for drift. The generated defaults are part of the headless engine; it needs neither Node nor CSS to load a theme.

Run `cargo test --locked --profile ci -p omgui-theme` to exercise the public API without a desktop. After installing desktop dependencies and building the native addon, run `node --test native/theme.test.mjs` and `node renderer/applyTheme.browser.mjs` from `desktop/` to check profile edits, assets and rendered styles. The font fixture comes from [Figtree v2.0.3](https://github.com/erikdkennedy/figtree/tree/be6cb018f2f93a9b1195f3dfd077123f718c65f8/fonts/ttf).
