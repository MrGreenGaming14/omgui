# Development

Prefer the project CLI over invoking individual build and test tools directly.
Run `node tooling/omgui-dev.mjs --help` from the repository root.

- `node tooling/omgui-dev.mjs features` lists features and their checks.
- `node tooling/omgui-dev.mjs verify <feature.behavior>` runs a focused check.
- `node tooling/omgui-dev.mjs verify --affected --plan` previews checks for the current changes. Omit `--plan` to run them.

Before running or reporting checks, read the [verification skill](.agents/skills/verify-omgui/SKILL.md).

An agent runs on one of Linux, macOS or Windows, never all three. Run checks locally for your own platform. Results for the other two come only from PR CI, so push to get them, and never claim a check passed on a platform you did not run it on.

The desktop renderer uses Astryx. For UI work, follow the [Astryx skill](.agents/skills/astryx/SKILL.md). Run `npx astryx` from `desktop/` to use the pinned version.
