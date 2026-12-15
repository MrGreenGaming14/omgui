# Release runbook

[Documentation index](README.md) · [Download verification](install.md) · [Updates and recovery](updates.md) · [Release acceptance](release-readiness.md#release-acceptance)

## Identify the candidate

Record the candidate SHA, version, tag, channel, workflow run, attempt, and platforms. One candidate is one run **and attempt**: package artifacts are named `omgui-release-<platform>-<run attempt>`, and the publisher downloads and checks only its own attempt's exact Linux x64 and Windows x64 archive and `.sha256` files before checksum, attestation or publication ([release.yml](../.github/workflows/release.yml), [nightly.yml](../.github/workflows/nightly.yml), [check-release-attempt.sh](../scripts/check-release-attempt.sh)). It never selects an earlier attempt's bytes. If a platform is missing, publication stops before attestation with a job summary naming the missing platform(s) and the recovery command; follow [Retrying a release run](#retrying-a-release-run). PR and branch CI do not build release archives. On `main`, the [release workflow](../.github/workflows/release.yml) runs CI for the pushed SHA. A merged PR also packages Linux and Windows x64 nightlies at `X.Y.(Z+1)-nightly.<run ID>`; a direct push does not release. After the checks and packaging pass, [`nightly.yml`](../.github/workflows/nightly.yml) attests and publishes those archives. Retention keeps the newest ten nightlies. If a candidate is pruned before QA completes, reselect another published build (see [Identify the candidate](#identify-the-candidate)) and start a new record: evidence from the pruned candidate does not carry over.

For each candidate, record the active rustc and the Go version embedded in netd from both package jobs' staging logs, per platform and SHA/run/attempt. Check the embedded Go meets the `netd/go.mod` minimum and falls within the supported Go release window (https://go.dev/doc/devel/release#policy); the module minimum is not the installed compiler.

**Stable:** merge the intended `X.Y.Z` workspace version, confirm `vX.Y.Z` does not exist, then run `gh workflow run release.yml --ref main -f publish=stable-draft` (or `stable` to publish immediately). Check the dispatched SHA. The workflow builds that version and publishes only after CI passes. A draft has no tag until published; verify its downloads before choosing **Publish release**. Stable and nightly builds retain the same trusted `nightly.yml` attestation identity. Bump the workspace version before the next stable release; do not relabel nightly bytes. [#630](https://github.com/MrGreenGaming14/omp-gui/issues/630) tracks macOS CI.

Require a green `release` run for the **same full SHA** and the run/attempt whose artifacts were published, including its [reusable CI checks](../.github/workflows/ci.yml) and both package jobs. A PR merge-ref run or a green neighbor commit does not substitute. `publish` runs only after that run's CI and packaging pass. Record the run that built the bytes. Treat publication as availability, not acceptance.

### Retrying a release run

A rerun starts a new **attempt** of the same run. Only package jobs that actually rerun upload artifacts for the new attempt, and the publisher accepts only `omgui-release-linux-x64-<attempt>` and `omgui-release-windows-x64-<attempt>` from that attempt.

- **Unpublished candidate:** rerun **all jobs** for the run so both package jobs and the publisher run in the same new attempt:

  ```bash
  gh run rerun RUN_ID
  ```

  Do not rerun only failed jobs or a single package job (`--failed`, `--job`): a one-platform retry leaves the other platform's artifact in the earlier attempt, and a publisher-only retry has no package artifacts in the new attempt. In both cases the publisher detects the missing platform(s) before checksum, attestation or publication, names them in the job summary, and makes no release. Record the new attempt and require both package jobs and `publish` to pass in that attempt; the attestation still names `nightly.yml@refs/heads/main`.
- **Already-published candidate:** never replace assets or relabel bytes under an existing version. The publisher's release check refuses an existing `v<version>`, and a full rerun must not be used to republish it. Withdraw a bad or incomplete release per [Withdraw a bad release](#withdraw-a-bad-release) and publish a corrected higher version.

## Know which bytes are being checked

| Source | What it provides |
| --- | --- |
| [`bash scripts/stage-release.sh`](../scripts/stage-release.sh) | Run `npm ci --prefix desktop` with Node.js 24 first. Produces a local Electron archive and `.sha256` under `target/release/` by default. Packages production `omgui-netd`, not the CI test daemon. Logs the active rustc and the Go version embedded in the staged netd binary. No attestation or publication. |
| CI `package` | Builds and validates the Electron payload on Linux and Windows x64 with the release profile. On the publishing path, uses the release version and uploads Actions artifact `omgui-release-<platform>-<run attempt>`, containing the archive and checksum. These are the bytes `publish` releases. |
| CI `publish` ([`nightly.yml`](../.github/workflows/nightly.yml)) | GitHub release, a nightly prerelease or a stable release, with the six assets below; checks the exact current-attempt package files, checks the package checksums, attests the archives and verifies the attestation before publishing. |

| Platform | Archive | SHA-256 | Build attestation |
| --- | --- | --- | --- |
| Linux x64 | `omgui-linux-x64.tar.gz` | `omgui-linux-x64.tar.gz.sha256` | `omgui-linux-x64.tar.gz.sigstore.json` |
| Windows x64 | `omgui-windows-x64.tar.gz` | `omgui-windows-x64.tar.gz.sha256` | `omgui-windows-x64.tar.gz.sigstore.json` |

Each archive root is the complete Electron runtime with no enclosing directory: `omgui`, its companions `omgui-bridge`, `omgui-sandbox-stub`, and `omgui-netd` (all with `.exe` on Windows), and the runtime's resources, libraries, and locales. Keep the entire extracted directory intact. GitHub's generated source archives aren't binaries. A matching staging checksum is not a signature or proof of origin.

For published verification, use [Install](install.md) with the archive and both sidecars from the **same tag and platform**. The checksum file names and hashes the tarball, not its extracted binary. The GitHub CLI verification inputs are the archive, `--bundle <archive>.sigstore.json`, `--repo MrGreenGaming14/omgui`, `--signer-workflow MrGreenGaming14/omgui/.github/workflows/nightly.yml`, and `--source-ref refs/heads/main`. Compare the release tag SHA and publishing run SHA as a separate release check. Do not treat an attestation for another workflow, branch or artifact as equivalent.

## Collect clean-machine evidence

Have a second person follow the public instructions on a clean Windows x64 machine and a supported Linux x64 desktop, plus any other platform the candidate explicitly claims. Use a normal account and no source tree or build environment to launch. Check the package contents, follow [Install](install.md) and [First run](first-run.md), open a disposable project, locate the harness, sign in, select a model, complete a chat, and exercise Files and Terminal. Record OS build/arch, desktop/runtime as applicable, reviewer, date, harness/version, full SHA, channel, tag, asset and digest. When using staged bytes, label them **staged**, record what provenance checks were unavailable, and repeat using the published assets before acceptance.

Copy this table into the release record. For each applicable platform, record **Pass**, **Fail**, **Blocked**, **Not run**, or **Not applicable** with actual results or a reason and evidence link; don't enter Pass for expected behavior alone.

| Check | Windows x64 | Linux x64 | What to record |
| --- | --- | --- | --- |
| Download, verify, extract and launch | Not run | Not run | Staged/published, asset and digest, checksum/provenance results, complete runtime directory, version shown |
| First chat, Files and Terminal | Not run | Not run | Project opens; chat finishes with selected harness/model; Files works. On Windows the **local** Terminal is unsupported and is a gap, not Not applicable; exercise the remote Terminal over netd where available. Windows Diff is a Q2 gap ([projectTerminal.ts](../desktop/host/projectTerminal.ts), [project_diff.rs](../crates/omgui-app-node/src/project_diff.rs)): record it as a gap, never a Not applicable (N/A) pass |
| Update and restart | Not run | Not run | Start from a prior verified build and disposable profile; record offered, installed and relaunched versions and the retained prior payload; if testing Nightly → Stable, confirm the change doesn't downgrade |
| Managed rollback (Q1) | Not run | Not run | Use **Updates → Oh My GUI → Restore … and restart** ([restore steps](updates.md#restore-the-previous-managed-desktop)). Record the running version after restart, that starting the replaced build again hands off to the restored one, and that a damaged predecessor is refused while the candidate keeps running. For a candidate built before this action existed, record Blocked. A managed rollback requires an existing managed prior: install a prior release and the candidate through the offered update channel, so `electron-updates/versions/app/active.json` records `previous` and keeps the prior payload. Two successive updater installs qualify; arbitrary feed choices do not, and a standalone-installed prior provides no managed predecessor |
| Manual recovery | Not run | Not run | Separate from Q1: set `electron-updates/versions/app/active.json` aside — only with the app fully closed and no startup handoff pending — and exercise [manual recovery](updates.md#roll-back-or-recover-manually); record the recovered version. A manual result cannot pass Q1 |
| Data retention after update or recovery | Not run | Not run | Reopen journals (snapshots are pruned to the newest two per session), project history, settings, profiles (the active or last profile cannot be deleted) and trust data — trusted update keys and accepted host trust — not just update keys; a version rollback restores no earlier data snapshot |
| Verification mismatch | Not run | Not run | Use disposable copies with a wrong checksum and, separately, a valid provenance bundle from a different release that omits the target digest. Confirm verification rejects both before installing; don't launch them. Swapping the two platform sidecars is not a provenance test: one signed bundle covers both archives |
| Permission spot-check | Not run | Not run | Follow [Permissions](permissions.md) with a view-only grant or harmless imported button; record what was actually denied or prompted for |
| Session Activity | Not run | Not run | Live and reopened timeline; keyboard and Chat navigation; coverage, comparison and grant boundaries; [large-session target](design/session-activity.md#metrics-and-release-fixture) |

Record unavailable channels or methods rather than fabricating test coverage. For two-machine netd coverage, link results from [#635](https://github.com/MrGreenGaming14/omp-gui/issues/635) or record it as not run; an archive test is not evidence that a networking mode works. Check public Markdown links and anchors and walk README → Install → First run → Troubleshooting as a signed-out reader. If the Wiki is available, verify its links lead to the canonical pages; it is not a release prerequisite or the only place for an instruction.

## Qualifying a new Antigravity (agy) release

The verified range is one floor and two exclusive ceilings in [`crates/omgui-harness/src/antigravity/mod.rs`](../crates/omgui-harness/src/antigravity/mod.rs): `VERIFIED_MIN` with `POLICY_MAX` for automatic approval and the Read-only gate, and `VERIFIED_MIN` with `USAGE_MAX` for the token-usage reader. Qualify a candidate with [the agy probe](../scripts/agy-probe/README.md), assessing the approval policy and the conversation database separately, and keep the boundary cases in `crates/omgui-harness/tests/antigravity.rs` green.

An unverified agy build still runs as a harness, but Read-only delegation is refused, Edits and Full fall back to Ask, and TokenMunchers gets no usage records for it. Ordinary Antigravity sessions are not held to these ceilings: the non-delegated path keeps its older 1.5.1 minimum ([mod.rs](../crates/omgui-harness/src/antigravity/mod.rs)). Each ceiling moves only after its own qualification passes on both Windows x64 and Linux x64: the approval policy for `POLICY_MAX`, the conversation database for `USAGE_MAX`. Record a single-platform result as not qualified. Moving a ceiling is a reviewed code change, never an operator setting: change the constant and its boundary coverage, not the installed agy.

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
