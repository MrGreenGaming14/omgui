---
name: verify-omgui
description: Use with poteto-mode in this repo to provision the environment with doctor and to reproduce, verify and ship changes through node tooling/omgui-dev.mjs.
---

Every command below is `node tooling/omgui-dev.mjs <command>` from the repository root. Commands print JSON; read `ok`, `problem` and `violations` fields rather than guessing from logs.

## Before any playbook step runs a check

1. Run `doctor --json`. Each entry in `tools` has `ok` and, when false, a `problem`.
2. If `ok` is false, run `doctor --fix`, then `doctor --json` again. Doctor installs the pinned versions into its cache; never install toolchains by hand, change `PATH` or substitute a system version.
3. Report tools that stay broken with their `problem` text and name which checks they block. Runtime and lifecycle checks need `desktop`, `addon`, `bundle` and, on Linux, `xvfb`. A missing tool is a blocker to report, not a reason to skip the check.

For parallel work, start each agent with `task start <name>`. It creates `../omgui-tasks/<name>` and runs `doctor --fix` there, so agents never share a checkout.

## Playbook steps mapped to commands

| Step | Command |
|---|---|
| Understand a feature | `features`, `inspect <feature>`, `dependencies <feature>` |
| Reproduce a bug | `verify <feature.behavior>`; drive the app with `launch`, `click`, `press`, `snapshot`, `screenshot` |
| Prove a change | `verify --affected --plan`, then `verify --affected`; add `--artifacts <dir>` for screenshots as evidence |
| Rust lint | `cargo clippy --locked --all-targets -p <crate> -- -D warnings` |
| Coverage did not drop | `coverage <feature> --check`, `audit` |
| Tests catch bugs | `mutate`; a viable survivor fails |
| Flake or regression | `history --check <id>`; compare failure rates across main runs |
| Performance | `history --check <id> --suggest-budgets`, `optimize --plan`; report metrics with `metric()` from `tooling/driver/metric.mjs` |
| Open or update a PR | `task ship`; `task sync <pr>` to merge its base |

## Rules

- The proof is the command output at the current head. Quote the check ids and their `status`.
- Never add `skip` or `todo` to tests, widen a timing budget or add a mutation equivalent to make a check pass. Fix the cause or report it.
- `task ship` enables GitHub auto-merge for ready PRs targeting non-default branches. Merges into `main` stay manual; `--draft` disables auto-merge.
