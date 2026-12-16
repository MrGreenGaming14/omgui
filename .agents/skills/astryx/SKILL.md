---
name: astryx
description: Use when building or changing desktop renderer pages, components, layouts, or themes with Astryx.
---

Run `npx astryx` commands from `desktop/` to use the project's pinned CLI.
The renderer entry point already loads the reset, component styles and Neutral theme.

## Pages and components

- For a new page, run `npx astryx build "<idea>"`, then `npx astryx template <name> <path>`. Keep the template's frame and spacing. Read `npx astryx docs layout` before changing the frame.
- For an existing page, keep its structure and add components inside its sections. Use `npx astryx template <Block>` for examples.
- Check props with `npx astryx component <Name>`. Buttons, badges, tokens and tabs use `label`; Text, Heading and Link take children. Boolean props start with `is` or `has`. Inputs take `value` and `onChange`.
- Use layout components instead of raw `div` or `span` elements. For dense data use Table or List/Item rows, not cards. Reserve Badge for counts.

## Styling and verification

- Prefer component props, then theme tokens such as `var(--color-*)`, `var(--spacing-*)` and `var(--radius-*)`. Avoid hardcoded colors, pixel values, new CSS imports, `@apply`, `xstyle` and utility classes. The build has no StyleX or Tailwind compiler.
- Change palettes, density and shared component spacing in the theme, not via `:root` overrides or per-page adjustments. Read `npx astryx docs theme`. Use `npx astryx theme add <slug>` to import a theme and extend it in code.
- Check the rendered UI. The desktop build runs `npx astryx doctor --built dist/renderer`; resolve failures before delivery.
- If asked for a standalone interactive page, run `npx astryx experimental export <page.tsx>`. Use `--reverse` to recover its source.
