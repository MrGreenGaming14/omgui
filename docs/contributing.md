# Contributing

[Documentation index](README.md)

## Prepare a change

- For source-build prerequisites and commands on Windows and Linux, follow [Install](install.md). The workspace uses stable Rust for the desktop app and sandbox stub, and Go for the networking companion (see [`netd/go.mod`](../netd/go.mod) for the version). Use a small test project rather than your daily workspace for manual checks.
- Search [GitHub Issues](https://github.com/MrGreenGaming14/omp-gui/issues) first. For a bug, gather a minimal, sanitized reproduction using [Troubleshooting](troubleshooting.md). Don't use public issues or pull requests for confidential or security-sensitive details.
- Keep the change focused. Describe the behavior before and after, link the related issue, and list the checks you actually ran, with the OS. Update the relevant user guide when the user-visible behavior changes. For dependency changes, keep the lockfile and cargo-hakari workspace-hack dependencies in sync; see the `hakari` job in [CI](../.github/workflows/ci.yml).
- Use Iced's `image-without-codecs` for image widgets and enable the formats each crate needs on `image`. Iced's `image` feature also enables AVIF encoding (`ravif` → `rav1e`), which OMGUI does not use. The optional `remote-video` feature uses H.264 and HEVC, not AV1.

## Test the affected behavior

Start with the owning crate, target, and test filter rather than running every workspace test. For example, from the repository root this runs one updater integration test against its local fixture:

```sh
cargo nextest run -p omgui-updater --test updater --cargo-profile ci --locked -E 'test(=check_stage_gate_swap_rollback)'
```

Use cargo-nextest `0.9.152` to match CI. For a unit test use `-p <crate> --lib`; for a binary use `-p <crate> --bin <binary>`; for integration tests select `-p <crate> --test <target>`. Keep `--cargo-profile ci --locked` and narrow the nextest filter to the changed behavior. Apply the platform setup below for tests that need it:

| | Linux | Windows |
| --- | --- | --- |
| CI runner | `ubuntu-24.04` | `windows-latest` |
| GUI tests | Install `xvfb`, `libxkbcommon-dev`, `libwayland-dev`, `libvulkan1`, and `mesa-vulkan-drivers`; prefix the command with `xvfb-run -a`. | Set `$env:ICED_TEST_BACKEND = 'tiny-skia'`. For shell fixtures, put Git for Windows' `bin` directory on `PATH` ahead of the WSL Bash launcher. |
| OMP bridge integration tests | Put the workflow's checksum-verified OMP `v19.0.0` Linux x64 binary on `PATH` as `omp`. | Put the workflow's checksum-verified OMP `v19.0.0` Windows x64 binary on `PATH` as `omp.exe`. |
| Rust doctests | For the affected crate, use `cargo test -p <crate> --doc --profile ci --locked --offline` after dependencies are available. | The CI workflow runs doctests on Linux only. |

For Rust tests that start companions, point `OMGUI_NETD` at the absolute path to a daemon built with `go build -C netd -tags omgui_netd_test -o <test-binary> ./cmd/omgui-netd`, and `OMGUI_SANDBOX_STUB` at the absolute path to the stub built with `cargo build -p omgui-sandbox-stub --profile ci --locked` (`target/ci/omgui-sandbox-stub`, with `.exe` on Windows). Keep these separate from the production archive. For netd changes, use `go test -C netd -race -count=1 -tags omgui_netd_test ./internal/<package>` for the affected package, with `-run` to narrow further as appropriate. CI runs the same race/test-tag combination across netd on both OSes and checks the SSH agent-only rule with the `forbidigo` linter.

[CI's platform workflow](../.github/workflows/ci-platform.yml) archives separate workspace library and binary/integration suites using the `ci` profile and lockfile, then runs them on two Linux shards and three Windows shards. Its default-off `remote-video` suite runs only on Linux under Xvfb, selecting `omgui-surfaces`, `omgui-ui-surfaces`, and `omgui` tests matching `surface` with `--features omgui/remote-video`. The top-level workflow also runs the UI-literal policy (`LINT_ENFORCE=1 bash scripts/lint-ui-literals.sh`). Use those workflow definitions for the exact CI setup, rather than assuming a local targeted run covers every job.

For packaging changes, [CI](../.github/workflows/ci-platform.yml) stages Windows and Linux x64 archives with `OMGUI_RELEASE_PROFILE=ci`. On pull request merges into `main` and stable dispatches, its package jobs build the release profile at the release version instead, and [`nightly.yml`](../.github/workflows/nightly.yml) publishes them once the run passes. See the [release runbook](release-runbook.md) for the distinction between local staging and publishing.

## Drive an isolated desktop copy

On Linux, a second launch with the same app data directory asks the running app to show its main window (or requests attention on Wayland). For parallel UI checks, give each copy its own data directory, project and virtual display. From the repository root, with a built `omgui` and Xvfb installed:

```sh
scratch=$(mktemp -d)
mkdir -p "$scratch/home" "$scratch/data/omgui" "$scratch/project"
port=43145  # Choose a different free TCP/UDP port for each copy.
cat > "$scratch/data/omgui/config.toml" <<EOF
version = 1
[network]
port = $port
[network.discovery]
mdns = false
EOF
env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET \
  HOME="$scratch/home" XDG_DATA_HOME="$scratch/data" \
  XDG_CONFIG_HOME="$scratch/config" XDG_CACHE_HOME="$scratch/cache" \
  dbus-run-session -- xvfb-run -a "$PWD/target/debug/omgui" "$scratch/project"
```

Keep the original desktop's data and project out of the test copy. Close the copy before removing its scratch directory. On Windows the launch guard is also scoped to the data directory; use a separate desktop or VM when sending automated mouse and keyboard input.

## Project license and third-party notices

The checkout has no repository-wide license file, and [GitHub repository metadata](https://api.github.com/repos/MrGreenGaming14/omp-gui) lists `license: null`. The [Lucide notice](../crates/omgui-ui-kit/LICENSE-lucide) and [OMP notice](../crates/omgui/LICENSE-omp) cover third-party material; they are not a license for the project as a whole. Public visibility and release downloads don't establish permission to reuse, modify, or redistribute the project. Preserve third-party notices and ask the project owner to clarify licensing before relying on any permission not expressly granted.
