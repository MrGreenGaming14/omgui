# Contributing

[Documentation index](README.md)

## Prepare a change

- For source-build prerequisites and commands on Windows and Linux, follow [Install](install.md). The workspace uses stable Rust for the desktop app and sandbox stub, and Go for the networking companion (see [`netd/go.mod`](../netd/go.mod) for the version). Use a small test project rather than your daily workspace for manual checks.
- Search [GitHub Issues](https://github.com/MrGreenGaming14/omp-gui/issues) first. For a bug, gather a minimal, sanitized reproduction using [Troubleshooting](troubleshooting.md). Don't use public issues or pull requests for confidential or security-sensitive details.
- Keep the change focused. Describe the behavior before and after, link the related issue, and list the checks you actually ran, with the OS. Update the relevant user guide when the user-visible behavior changes. For dependency changes, keep `Cargo.lock` in sync and run `python3 scripts/ci-rust.py backend --check-only` to check all targets and features for desktop framework dependencies.

## Test the affected behavior

Start with the owning crate, target, and test filter rather than running every workspace test. For example, from the repository root this runs one updater integration test against its local fixture:

```sh
cargo nextest run -p omgui-updater --test updater --cargo-profile ci --locked -E 'test(=check_stage_gate_swap_rollback)'
```

Use cargo-nextest `0.9.152` to match CI. For a unit test use `-p <crate> --lib`; for a binary use `-p <crate> --bin <binary>`; for integration tests select `-p <crate> --test <target>`. Keep `--cargo-profile ci --locked` and narrow the nextest filter to the changed behavior. Apply the platform setup below for tests that need it:

| | Linux | Windows |
| --- | --- | --- |
| CI runner | `ubuntu-24.04` | `windows-latest` |
| Desktop tests | Run Electron smoke tests under `xvfb-run -a` on machines without a display. | For shell fixtures, put Git for Windows' `bin` directory on `PATH` ahead of the WSL Bash launcher. |
| OMP bridge integration tests | Put the workflow's checksum-verified OMP `v19.0.0` Linux x64 binary on `PATH` as `omp`. | Put the workflow's checksum-verified OMP `v19.0.0` Windows x64 binary on `PATH` as `omp.exe`. |
| Rust doctests | For the affected crate, use `cargo test -p <crate> --doc --profile ci --locked --offline` after dependencies are available. | The CI workflow runs doctests on Linux only. |

For Rust tests that start companions, point `OMGUI_NETD` at the absolute path to a daemon built with `go build -C netd -tags omgui_netd_test -o <test-binary> ./cmd/omgui-netd`, and `OMGUI_SANDBOX_STUB` at the absolute path to the stub built with `cargo build -p omgui-sandbox-stub --profile ci --locked` (`target/ci/omgui-sandbox-stub`, with `.exe` on Windows). Keep these separate from the production archive. For netd changes, use `go test -C netd -race -count=1 -tags omgui_netd_test ./internal/<package>` for the affected package, with `-run` to narrow further as appropriate. CI runs the same race/test-tag combination across netd on both OSes and checks the SSH agent-only rule with the `forbidigo` linter.

[Backend CI](../.github/workflows/ci-platform.yml) compiles the Rust test binaries once per OS with the unoptimized `ci` profile and lockfile. Separate Actions steps run unit/binary tests and integration tests from that same nextest binary list. Compare the integration step's elapsed time, not the sum of parallel case durations, against the compile step. Linux additionally runs affected doctests and, when `omgui-surfaces` is selected, a separate `remote-video` run. The video profile leaves document rendering and the PPTX corpus to the default backend run. Both platforms reuse the sandbox stub and test-tagged daemon from `main` when their inputs match. The race-detector checks still run independently.

For a visual comparison with LibreOffice, put `soffice` on `PATH` and run `cargo test -p omgui-surfaces --test pptx_reference renders_match_libreoffice -- --ignored --nocapture`. For the separate large-deck timing check, follow [the corpus generator instructions](../scripts/pptx-corpus.py).

Scoped backend tests for the app, addon, harness, MCP or surfaces select `omgui-ci-features` alongside the affected packages so Cargo can reuse the workspace's compiled dependencies. No product depends on it. After changing third-party dependencies or features, run `cargo hakari generate` (cargo-hakari 0.9.39) and `cargo update --workspace` to refresh the feature set and lockfile. Don't run `cargo hakari manage-deps`: that would change production builds.

[Electron CI](../.github/workflows/ci.yml) runs `npm ci`, `npm run typecheck`, `npm run test:unit` and `npm run build` from `desktop/` on Linux and Windows. The setup summary explains each native test decision per OS. For example, `host/projectDiff.ts` runs `node --test native/project-diff.test.mjs` on Linux only. Renderer-only PRs need no addon on either OS. A cached addon still runs its selected tests but skips the Rust build caches and compilation.

Linux checks for desktop framework dependencies once across all targets and features, including Windows. The backend job checks the workspace. When only Electron needs Rust, its Linux job checks the standalone addon instead.

Shared bindings, production changes in direct or transitive Cargo dependencies of the addon, unknown inputs, unavailable comparisons, `main` and manual runs get the full native suite. Dev-only dependency edges and unrelated test fixtures don't trigger the addon. To run both suites locally, build the addon with `npm run build:native -- --profile ci`, then run `npm test`.

When adding a `native/*.test.mjs` file or changing what a native test reads, update the [Electron input map](../scripts/ci_electron.py). Include indirect fixtures and host imports. Keep shared bindings out of the map so changes to them run all native tests. Only mark a file Linux-only when **every** normally enabled case skips Windows. Review these flags when changing platform guards.

From a built `desktop/` on Linux, `npm run smoke` checks the workspace, including queued messages and layout persistence. Run `--user-tiles-only` for authoring and cold restart, `--themes-only` for theme reload, or `--background-only` for notifications and pending questions, e.g. `npm run smoke -- --background-only`.

`npm run smoke -- --live-command` and `npm run smoke -- --live-files` advance when the preview is visible. Add `--paced` for a demonstration or set `OMGUI_SCREENSHOT=/tmp/preview.png` to capture each inspected preview. Run `node renderer/composerGlow.browser.mjs` separately for performance measurements; add `--stream` to measure typing during a reply.

After `npm ci` in `desktop/`, run `python3 scripts/ci_electron.py | node desktop/check-native-inputs.mjs` from the repository root. CI checks the test inventory, registered paths, transitive local imports and fixture URLs without loading the addon. Also review runtime file reads, subprocess scripts and shared Rust callers by hand.

Running Electron from a source checkout? Open **Settings → General → Developer → Enable Fast Refresh**. Save drafts and notes first: switching modes reloads the window, but running tasks continue. **Disable Fast Refresh** returns to the last bundled UI and stops the watcher. The setting lasts until you quit. Packaged releases do not include source files or the development server and do not show this control.

To launch directly into live UI development, run these commands from `desktop/` with Node.js 24:

```sh
npm ci
npm run build:native -- --profile ci
npm run dev
```

After setup, only `npm run dev` is needed. It builds the bundled UI, opens Electron and starts a loopback-only Vite server. Save CSS or React components to update the open window. Compatible component edits preserve state; changes outside a refresh boundary can reload the renderer and discard unsaved UI state. Fix a syntax error and save again to clear the error overlay.

Restart `npm run dev` after editing main or preload code. For Rust changes, quit, rebuild the native addon, then start development again. `npm run build` and `npm start` still use the bundled renderer without a server.

### Register and select integration tests

Every Cargo integration target has one entry in the [backend test inventory](../scripts/integration-tests.json). The scheduling unit is `package:target`, not an individual test function. **In the same PR as a test change:**

1. Add, rename or remove its entry alongside the Cargo target. Describe the behavior in `covers`. A new case in an existing target inherits its entry: check that the description and inputs still cover every case. Split the target if unrelated cases would otherwise need expensive shared setup.
2. List shared test modules, fixtures and runtime files in `inputs` as exact repository paths or recursive directories ending in `/`. List any separately built workspace executables in `helpers` by package name. Document tool, platform, feature and opt-in requirements in `requires`. For an input that cannot be scoped, use `always` with the reason to run the target on every backend check. Do not copy the Cargo dependency graph into the inventory.
3. From the repository root run `python3 -m unittest discover -s scripts -p test_ci_integrations.py` and `python3 scripts/ci-scope.py --pr origin/main HEAD` after committing. Review the selected **and skipped** targets. Include the local test command and any new runtime inputs in the PR. CI checks registrations against Cargo metadata and the built targets against nextest. Reviewers still need to check for undeclared file reads and helper processes.

For example, `omgui-theme:theme_docs` reads `docs/themes.md`. Its entry includes `"inputs": ["docs/themes.md"]`, so editing just that document runs `cargo nextest run --locked --cargo-profile ci -p omgui-theme --test theme_docs` without the unrelated file and asset tests. Similarly, `netd/` schedules the Rust IPC, P2P and SSH tests as well as Go checks.

On PRs, Rust unit and binary tests run for changed crates, reverse dependencies and owners of selected integration targets. Dev dependencies affect only the direct consumer's tests. Register cross-crate unit fixtures in `scripts/ci_integrations.py` as well as any integration readers. Windows omits entire test binaries gated to Unix or Linux, not individual platform-specific cases in mixed suites.

Unrelated docs need only setup. A previous PR head is reused only after a successful run with the current base in its history; otherwise CI considers the whole PR. Every `main` push and manual run gets the full normally enabled backend suite, as do uncertain diffs and global build changes. Ignored tests remain opt-in.

For an audited subset of `omgui-harness` and `omgui-app`, the [behavior reviews](../scripts/integration-behaviors.json) refine Cargo's selection. `files` groups **exact** paths relative to the package's `src/`. Each review names the targets, the groups they exercise (`uses`), and the evidence (`why`). An empty `uses` list means independent of those named groups only. An absent target or unlisted file keeps normal Cargo coverage. For example, `claude/driver.rs` exercises the Claude driver, native and updater tests, but the Jam runner registers a scripted adapter. Changing the harness registry or scripted implementation still runs the Jam runner.

When a test starts using a new behavior, or a source file gains a shared caller, update the review in that PR or remove the narrowing. Check indirect calls, runtime helpers, and registry-built adapters, not just imports. Review every affected target before adding a group; list only files whose entire behavior fits it. CI rejects stale sources, unknown groups, duplicate reviews and groups without an owning test. Editing the reviews runs the full suite. Direct test and fixture edits, unreviewed dependency changes, and runtime helper changes always take precedence over skips.

The setup summary shows the Rust packages and integration decisions. Set the Actions repository variable `CI_INTEGRATIONS` to `shadow` to report integration selection while running the full suites on scheduled backend and Electron jobs, or `full` to force both suites on every PR. Leave it unset for affected-only PR execution.

PR and branch CI test Electron but do not stage release archives. To stage one locally with Node.js 24, run `npm ci --prefix desktop` followed by `bash scripts/stage-release.sh`. On `main`, [release.yml](../.github/workflows/release.yml) builds the versioned Windows and Linux x64 archives; [nightly.yml](../.github/workflows/nightly.yml) attests and publishes them only after CI passes. See the [release runbook](release-runbook.md).

### Opt-in checks for real sandbox providers

These tests are ignored by default. Use a disposable project and provider assets prepared outside the tests. The tests do not install a provider, elevate privileges, pull an image, or provision a guest. Missing prerequisites fail the selected test, not skip it.

| Filter | Prerequisites |
| --- | --- |
| `real_provider_docker` | Linux, a working local Docker Unix socket, an already available native-architecture Linux image in `OMGUI_TEST_DOCKER_IMAGE`, and the absolute path of an image-compatible Linux stub in `OMGUI_SANDBOX_STUB`. The image must be able to write its working directory and have `/bin/sh`, `cat`, and `tar`. |
| `real_provider_qemu` | Linux x86-64 with `qemu-system-x86_64`; accessible KVM enables acceleration, otherwise QEMU uses software emulation. Set `OMGUI_TEST_VM_DISK` to an absolute disposable raw disk. Optionally set `OMGUI_TEST_VM_KERNEL` to an absolute bootable `bzImage` when the filesystem is directly on `/dev/vda`; otherwise the disk must boot on its own. |
| `real_provider_firecracker` | Linux x86-64 with Firecracker and working access to `/dev/kvm`. Set `OMGUI_TEST_FIRECRACKER_KERNEL` to an absolute guest ELF kernel and `OMGUI_TEST_FIRECRACKER_ROOTFS` to an absolute disposable raw Linux root filesystem. The kernel must support the serial console, virtio block and the guest filesystem. |
| `real_ovnfs_checkout_isolated_patch_and_unmount` | Git and a current [ovnfs](https://github.com/stencil-hq/ovnfs) on `PATH`; Linux with working FUSE and `fusermount3`, or macOS with working ovnfs mounts. The user must be able to create mounts under their temporary directory without elevation. |

For both VM tests, boot a Linux guest that brings up devtmpfs and sysfs and has a writable `/workspace`, `/bin/sh`, `cat` and `tar`. Its init must set `/dev/ttyS0` to raw, no-echo mode, stop any console/getty output there, and connect the matching `omgui-sandbox-stub /workspace` stdin and stdout to that serial port. Keep stderr off the protocol port. The tests exercise the real handshake, command status and file round trip, and check that the VM has no network device other than loopback, the input disk is unchanged, and the process and temporary state are removed without a guest shutdown handshake. The Docker check also inspects the daemon for leftover containers. The ovnfs check requires a real mount and verifies patch isolation, source Git metadata and unmount on both close and drop.

After preparing a provider, run only its filter from the repository root:

```sh
cargo test -p omgui-sandbox --lib --features vm,ovnfs --profile ci --locked <filter> -- --ignored --nocapture
```

For the separate offline Electron path, build the desktop and native addon normally, then run `xvfb-run -a npm --prefix desktop run smoke -- --sandbox-providers-only` on Linux. This checks the real Sandbox tile and settings confirmation with the provider binaries absent from the desktop's isolated `PATH`; it is not evidence of a real daemon, guest, or mount.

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

### Measure a small Linux workload fixture

With cgroup v2 and systemd user delegation, run the two cases sequentially. Set `toolchain` to the directory containing the actual `rust-analyzer`, `rustc`, and Cargo binaries, not rustup shims (the service has an empty home):

```sh
toolchain=/usr/bin  # Or: toolchain=$(dirname "$(rustup which rust-analyzer)")
for layout in same distinct; do
  systemd-run --user --pipe --wait --quiet --collect --service-type=exec \
    --unit=omgui-pressure-measure -p 'Delegate=memory pids' \
    -p MemoryHigh=320M -p MemoryMax=384M -p MemorySwapMax=32M \
    -p TasksMax=96 -p CPUQuota=100% -p RuntimeMaxSec=35s \
    /usr/bin/env -i PATH="$toolchain:/usr/bin:/bin" /usr/bin/python3 -I \
    "$PWD/scripts/runtime-pressure-measure.py" "$layout" || break
done
```

Two real LSP clients open the same generated 128-function Rust tree or one generated tree each. The fixture verifies document symbols, disconnects and reconnects one client, and samples aggregate and per-client cgroup charges, PSI, swap, memory events and analyzer/descendant RSS. No user project, credentials, registry downloads, build scripts or macros are needed. The script refuses to start outside its capped transient unit. This measures direct analyzer connections, not OMP server reuse or an oomd incident. Do not add pressure to the host to exercise admission or attribution; use the deterministic fixtures.

## Project license and third-party notices

The checkout has no repository-wide license file, and [GitHub repository metadata](https://api.github.com/repos/MrGreenGaming14/omp-gui) lists `license: null`. The [Lucide notice](../desktop/renderer/LICENSE-lucide), [OMP notice](../desktop/assets/LICENSE-omp), [Figtree notice](../desktop/native/fixtures/figtree.LICENSE.txt) and [LobeHub notice](../desktop/renderer/LICENSE-LobeHub) cover third-party material; they are not a license for the project as a whole. Public visibility and release downloads don't establish permission to reuse, modify, or redistribute the project. Preserve third-party notices and ask the project owner to clarify licensing before relying on any permission not expressly granted.
