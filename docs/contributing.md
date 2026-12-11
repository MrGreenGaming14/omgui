# Contributing

[Documentation index](README.md)

## Prepare a change

- For source-build prerequisites and commands on Windows and Linux, follow [Install](install.md). The workspace uses stable Rust for the desktop app and sandbox stub, and Go for the networking companion (see [`netd/go.mod`](../netd/go.mod) for the version). Use a small test project rather than your daily workspace for manual checks.
- Search [GitHub Issues](https://github.com/MrGreenGaming14/omp-gui/issues) first. For a bug, gather a minimal, sanitized reproduction using [Troubleshooting](troubleshooting.md). Don't use public issues or pull requests for confidential or security-sensitive details.
- Keep the change focused. Describe the behavior before and after, link the related issue, and list the checks you actually ran, with the OS. Update the relevant user guide when the user-visible behavior changes. For dependency changes, follow [the workspace-hack maintenance steps](#measure-backend-build-reuse).
- Use Iced's `image-without-codecs` for image widgets and enable the formats each crate needs on `image`. Iced's `image` feature also enables AVIF encoding (`ravif` → `rav1e`), which OMGUI does not use. The optional `remote-video` feature uses H.264 and HEVC, not AV1.

## Test the affected behavior

Start with the owning crate, target, and test filter rather than running every workspace test. For example, from the repository root this runs one updater integration test against its local fixture:

```sh
cargo nextest run -p omgui-updater --test updater --cargo-profile ci --locked -E 'test(=check_stage_gate_swap_rollback)'
```

Use cargo-nextest `0.9.152` to match CI. For a unit test use `-p <crate> --lib`; for a binary use `-p <crate> --bin <binary>`; for integration tests select `-p <crate> --test <target>`. Keep `--cargo-profile ci --locked` and narrow the nextest filter to the changed behavior. Apply the platform setup below for tests that need it:

| | Linux | Windows | macOS (Apple Silicon) |
| --- | --- | --- | --- |
| CI runner | `ubuntu-24.04` | `windows-latest` | `macos-latest` |
| Shell fixtures | Use Bash. | Put Git for Windows' `bin` directory on `PATH` ahead of the WSL Bash launcher. | Use Bash. No Xvfb or Iced test backend is needed. |
| OMP bridge integration tests | Put the workflow's checksum-verified OMP `v19.0.0` Linux x64 binary on `PATH` as `omp`. | Put the workflow's checksum-verified OMP `v19.0.0` Windows x64 binary on `PATH` as `omp.exe`. | Put the workflow's checksum-verified OMP `v19.0.0` Darwin arm64 binary on `PATH` as `omp`. |
| Rust doctests | For the affected crate, use `cargo test -p <crate> --doc --profile ci --locked --offline` after dependencies are available. | CI runs doctests on Linux only. | CI runs doctests on Linux only. |

For Rust tests that start companions, point `OMGUI_NETD` at the absolute path to a daemon built with `go build -C netd -tags omgui_netd_test -o <test-binary> ./cmd/omgui-netd`, and `OMGUI_SANDBOX_STUB` at the absolute path to the stub built with `cargo build -p omgui-sandbox-stub --profile ci --locked` (`target/ci/omgui-sandbox-stub`, with `.exe` on Windows). Keep these separate from the production archive. For netd changes, use `go test -C netd -race -count=1 -tags omgui_netd_test ./internal/<package>` for the affected package, with `-run` to narrow further as appropriate. CI runs the same race/test-tag combination across netd on all three OSes and checks the SSH agent-only rule with the `forbidigo` linter.

[CI's backend workflow](../.github/workflows/ci-platform.yml) runs headless Rust library, binary, and integration tests in two crate shards per OS with the unoptimized `ci` profile and lockfile. The legacy Iced app and UI crates are excluded on all OSes. Linux additionally runs backend doctests and the default-off `omgui-surfaces/remote-video` suite; Linux-specific X11 capture, `/proc`, Firecracker and Linux release fixtures are not macOS coverage. The [top-level workflow](../.github/workflows/ci.yml) installs from the desktop lockfile, typechecks, builds the native addon, runs TypeScript and native tests, and builds Electron on all three OSes. On macOS CI also runs `npm run smoke -- --startup-only` from `desktop/` after building, with isolated app data and no account required. For TypeScript unit tests alone, run `npm run test:unit` from `desktop/`.

CI selects Rust, Go, Electron, and generated-theme checks by changed path. A docs-only change needs only setup. An Electron native-addon change runs both Rust and Electron. Updates to an already-green PR compare against its last pushed head; if that head hasn't passed, CI checks the whole PR so a docs commit cannot hide a failing test. Manual CI runs check everything.

PR and branch CI test Electron but do not stage release archives. To stage one locally with Node.js 24, run `npm ci --prefix desktop` followed by `bash scripts/stage-release.sh`. On `main`, [release.yml](../.github/workflows/release.yml) builds the versioned Windows and Linux x64 archives; [nightly.yml](../.github/workflows/nightly.yml) attests and publishes them only after CI passes. See the [release runbook](release-runbook.md).

## Measure backend build reuse

Use `cargo-hakari` 0.9.39. When adding a backend crate, put `omgui-workspace-hack = { workspace = true, optional = true }` under its `[dependencies]`. For dependency changes, run `cargo hakari generate && cargo update --workspace` and include the generated manifest and lockfile changes. CI runs `cargo hakari generate --diff`, `cargo hakari manage-deps --dry-run`, and `cargo hakari verify`. The backend script opts into the union (including dev features such as `tokio/test-util`) only for the headless test graph. The default native addon, helper and release builds do not opt in. The release cache stays separate: optimized binaries cannot reuse artifacts from the `ci` profile even when features agree.

From the checkout root, compare each shard against its own warmed full **backend** selection. Run the baseline and candidate with the same host, Rust toolchain and input SHA. Fresh target directories and a disabled compiler wrapper distinguish Cargo reuse from an sccache hit:

```bash
set -e
export RUSTC_WRAPPER=
root=$(mktemp -d)
for mode in baseline unified; do
  flags=()
  if [[ $mode == baseline ]]; then flags+=(--without-unification); fi
  for shard in 1 2; do
    export CARGO_TARGET_DIR="$root/$mode-$shard"
    python3 scripts/ci-rust.py backend --build-only "${flags[@]}"
    python3 scripts/ci-rust.py backend --build-only --shard "$shard" --shards 2 "${flags[@]}"
  done
done
```

Record the second build's `third-party packages compiled` and `units` for each pair; a package is counted once even when Cargo rebuilds both host and target units. Build timings are saved under each target directory in `cargo-timings/`; remove the scratch directory when finished. This comparison excludes Iced, doctests, the separate remote-video feature suite, and optimized packaging.

For CI critical-path timings, compare the base run's single Rust backend test step against the slower of the two candidate test steps **per OS**, using the same runner image and cache warmth. Record restore hit/miss, the Rust compile and test-step durations, and the total backend lane duration (including Linux extras); also report both shard times and the sum as runner cost. A local sequential run is not a parallel CI timing.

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

The checkout has no repository-wide license file, and [GitHub repository metadata](https://api.github.com/repos/MrGreenGaming14/omp-gui) lists `license: null`. The [Lucide notice](../crates/omgui-ui-kit/LICENSE-lucide), [OMP notice](../crates/omgui/LICENSE-omp) and [LobeHub notice](../desktop/renderer/LICENSE-LobeHub) cover third-party material; they are not a license for the project as a whole. Public visibility and release downloads don't establish permission to reuse, modify, or redistribute the project. Preserve third-party notices and ask the project owner to clarify licensing before relying on any permission not expressly granted.
