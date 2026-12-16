# Development

Prefer the project CLI over invoking individual build and test tools directly.
Run `node tooling/omgui-dev.mjs --help` from the repository root.

- `node tooling/omgui-dev.mjs features` lists features and their checks.
- `node tooling/omgui-dev.mjs verify <feature.behavior>` runs a focused check.
- `node tooling/omgui-dev.mjs verify --affected --plan` previews checks for the current changes. Omit `--plan` to run them.

The desktop renderer uses Astryx. For UI work, follow the [Astryx skill](tooling/skills/astryx/SKILL.md). Run `npx astryx` from `desktop/` to use the pinned version.
