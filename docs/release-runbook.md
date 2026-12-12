# Release runbook

[Documentation index](README.md) · [Download verification](install.md) · [Updates and recovery](updates.md)

## Identify the candidate

Record the candidate SHA, version, tag, channel, workflow run, attempt, and platforms. PR and branch CI do not build release archives. On `main`, the [release workflow](../.github/workflows/release.yml) runs CI for the pushed SHA. A merged PR also packages Linux and Windows x64 nightlies at `X.Y.(Z+1)-nightly.<run ID>`; a direct push does not release. After the checks and packaging pass, [`nightly.yml`](../.github/workflows/nightly.yml) attests and publishes those archives. Retention keeps the newest ten nightlies.

**Stable:** merge the intended `X.Y.Z` workspace version, confirm `vX.Y.Z` does not exist, then run `gh workflow run release.yml --ref main -f publish=stable-draft` (or `stable` to publish immediately). Check the dispatched SHA. The workflow builds that version and publishes only after CI passes. A draft has no tag until published; verify its downloads before choosing **Publish release**. Stable and nightly builds retain the same trusted `nightly.yml` attestation identity. Bump the workspace version before the next stable release; do not relabel nightly bytes. [#630](https://github.com/MrGreenGaming14/omp-gui/issues/630) tracks macOS CI.

Require a green `release` run for the **same full SHA**, including its [reusable CI checks](../.github/workflows/ci.yml) and both package jobs. A PR merge-ref run or a green neighbor commit does not substitute. `publish` runs only after that run's CI and packaging pass. Record the run that built the bytes. Treat publication as availability, not acceptance.

## Know which bytes are being checked

| Source | What it provides |
| --- | --- |
| [`bash scripts/stage-release.sh`](../scripts/stage-release.sh) | Run `npm ci --prefix desktop` with Node.js 24 first. Produces a local Electron archive and `.sha256` under `target/release/` by default. Packages production `omgui-netd`, not the CI test daemon. No attestation or publication. |
| CI `package` | Builds and validates the Electron payload on Linux and Windows x64 with the release profile. On the publishing path, uses the release version and uploads Actions artifact `omgui-release-<platform>-<run attempt>`, containing the archive and checksum. These are the bytes `publish` releases. |
| CI `publish` ([`nightly.yml`](../.github/workflows/nightly.yml)) | GitHub release, a nightly prerelease or a stable release, with the six assets below; checks the package checksums, attests the archives and verifies the attestation before publishing. |

| Platform | Archive | SHA-256 | Build attestation |
| --- | --- | --- | --- |
| Linux x64 | `omgui-linux-x64.tar.gz` | `omgui-linux-x64.tar.gz.sha256` | `omgui-linux-x64.tar.gz.sigstore.json` |
| Windows x64 | `omgui-windows-x64.tar.gz` | `omgui-windows-x64.tar.gz.sha256` | `omgui-windows-x64.tar.gz.sigstore.json` |

Each archive root is the complete Electron runtime with no enclosing directory: `omgui`, its companions `omgui-bridge`, `omgui-sandbox-stub`, and `omgui-netd` (all with `.exe` on Windows), and the runtime's resources, libraries, and locales. The Windows archive also contains `omgui-sandbox-stub-linux`, a statically linked `linux/amd64` sandbox guest executable used by Docker Desktop. Staging checks the extracted ELF for both stable and nightly packaging. Keep the entire extracted directory intact. GitHub's generated source archives aren't binaries. A matching staging checksum is not a signature or proof of origin.

For published verification, use [Install](install.md) with the archive and both sidecars from the **same tag and platform**. The checksum file names and hashes the tarball, not its extracted binary. The GitHub CLI verification inputs are the archive, `--bundle <archive>.sigstore.json`, `--repo MrGreenGaming14/omgui`, `--signer-workflow MrGreenGaming14/omgui/.github/workflows/nightly.yml`, and `--source-ref refs/heads/main`. Compare the release tag SHA and publishing run SHA as a separate release check. Do not treat an attestation for another workflow, branch or artifact as equivalent.

## Collect clean-machine evidence

Have a second person follow the public instructions on a clean Windows x64 machine and a supported Linux x64 desktop, plus any other platform the candidate explicitly claims. Use a normal account and no source tree or build environment to launch. Check the package contents, follow [Install](install.md) and [First run](first-run.md), open a disposable project, locate the harness, sign in, select a model, complete a chat, and exercise Files and Terminal. Record OS build/arch, desktop/runtime as applicable, reviewer, date, harness/version, full SHA, channel, tag, asset and digest. When using staged bytes, label them **staged**, record what provenance checks were unavailable, and repeat using the published assets before acceptance.

Copy this table into the release record. For each applicable platform, record **Pass**, **Fail**, **Not run**, or **Not applicable** with actual results or a reason and evidence link; don't enter Pass for expected behavior alone.

| Check | Windows x64 | Linux x64 | What to record |
| --- | --- | --- | --- |
| Download, verify, extract and launch | Not run | Not run | Staged/published, asset and digest, checksum/provenance results, complete runtime directory, version shown |
| First chat, Files and Terminal | Not run | Not run | Project opens; chat finishes with selected harness/model; Files and Terminal work |
| Update and restart | Not run | Not run | Start from a prior verified build and disposable profile; record offered, installed and relaunched versions; if testing Nightly → Stable, confirm the change doesn't downgrade |
| Rollback or manual recovery | Not run | Not run | Exercise **Roll back to** if a managed prior exists (use two successive managed installs where available); otherwise follow manual recovery. Record recovered version and retained project/history/settings |
| Verification mismatch | Not run | Not run | Use disposable copies with a wrong checksum and, separately, nonmatching provenance. Confirm verification rejects both before installing; don't launch them |
| Permission spot-check | Not run | Not run | Follow [Permissions](permissions.md) with a view-only grant or harmless imported button; record what was actually denied or prompted for |
| Session Activity | Not run | Not run | Live and reopened timeline; keyboard and Chat navigation; coverage, comparison and grant boundaries; [large-session target](design/session-activity.md#metrics-and-release-fixture) |

Record unavailable channels or methods rather than fabricating test coverage. For two-machine netd coverage, link results from [#635](https://github.com/MrGreenGaming14/omp-gui/issues/635) or record it as not run; an archive test is not evidence that a networking mode works. Check public Markdown links and anchors and walk README → Install → First run → Troubleshooting as a signed-out reader. If the Wiki is available, verify its links lead to the canonical pages; it is not a release prerequisite or the only place for an instruction.

### Docker sandbox checks

Run the Docker provider's offline unit tests without a Docker daemon:

```sh
cargo test --locked --profile ci -p omgui-sandbox --lib provider::docker_tests::
```

For live checks, prepare a trusted, already local image for the daemon's Linux architecture and set its name in `OMGUI_TEST_DOCKER_IMAGE`. The image needs `/bin/sh`, `cat`, `tar`, and a writable `/workspace`; have `tar` on the host's `PATH` too. On Windows, use Docker Desktop in Linux-containers mode (WSL 2) and set `OMGUI_SANDBOX_STUB_LINUX` to the absolute local-drive path of the extracted `omgui-sandbox-stub-linux`. On Linux, use a local Docker Unix socket and set `OMGUI_SANDBOX_STUB` to an absolute image-compatible Linux stub path. Run the ignored checks explicitly; they do not install Docker or pull images:

```sh
cargo test --locked --profile ci -p omgui-sandbox --lib provider::real_provider_tests::real_provider_docker -- --ignored --exact --nocapture
cargo test --locked --profile ci -p omgui-sandbox --lib provider::real_provider_tests::real_provider_docker_network_authority -- --ignored --exact --nocapture
```

The first test checks the stub handshake, guest writes, host write-back, default network denial, and container cleanup. To time a representative checkout, extract a `git archive` of the intended revision into a disposable directory (not your working checkout), set `OMGUI_TEST_DOCKER_SYNC_WORKSPACE` to its absolute path, and run the first command. Use a private, disposable directory on a Windows UNC share to include that path case. The test prints copy-in and copy-out durations within its 90-second guest operation deadline and normal workspace limits. Record platform, image, revision, sample size/file count and times. These timings measure the copy protocol end to end, not a bind-mount baseline. The second test checks the effective guest interfaces for a denied opt-in, an enabled toggle, and an opted-down task. It does not make an external connection.

## Release notes and publication

Use this outline for reviewed release notes. The nightly workflow already generates a commit list and appends an Install/First run/Troubleshooting footer pinned to the candidate's SHA ([nightly.yml](../.github/workflows/nightly.yml)); add candidate-specific information when accepting a release. Replace `SHA` with the candidate's immutable source SHA — the same one the nightly footer uses — so the links resolve to the reviewed docs revision. If the docs reviewed for this candidate weren't merged at that SHA, link an explicit public docs revision and disclose the difference.

```markdown
## <version> · <Stable or Nightly> · <source SHA>
- Highlights: <user-visible changes>
- Breaking changes and migration: <affected users, backup and migration steps, or none>
- Known issues and supported platforms: <limitations, untested paths, and issue links>
- Downloads: <archive names by platform; checksum and provenance beside each>
- Evidence: <same-SHA CI and clean-machine results; identify unrun coverage>
- Help: [Install and verify](https://github.com/MrGreenGaming14/omp-gui/blob/SHA/docs/install.md) · [First run](https://github.com/MrGreenGaming14/omp-gui/blob/SHA/docs/first-run.md) · [Updates and recovery](https://github.com/MrGreenGaming14/omp-gui/blob/SHA/docs/updates.md) · [Troubleshooting](https://github.com/MrGreenGaming14/omp-gui/blob/SHA/docs/troubleshooting.md)
```

After publication, confirm the public release opens, the tag resolves to the intended commit, the prerelease flag and version match the channel and build, the assets are complete, and every listed platform's downloaded bytes verify. Check versioned notes links and complete published clean-machine evidence. Verify the offer from a prior build on the advertised channel. Leave no unsupported platform or unverified path marked ready.

## Withdraw a bad release

Block acceptance for failed verification, wrong SHA/tag/manifest, release-critical regressions (startup, data loss, permissions), or missing required evidence. If a bad or unverifiable build is public, notify the maintainer, record the affected tag/assets and reason, and withdraw the public release from downloads and update offers. Verify it's gone from the public listing and fresh feed checks. Preserve the SHA, digests, workflow URLs and relevant diagnostic evidence. Don't replace bytes under the same version; publish a corrected, higher version after rechecking it. Post a notice with the affected versions and link to [manual recovery](updates.md#roll-back-or-recover-manually). Withdrawal doesn't undo downloads or installs, and changing channels is not a rollback.
