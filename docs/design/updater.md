# Updater

For operating instructions, see [Updates](../updates.md) and the [Release runbook](../release-runbook.md).

The updater checks GitHub for the app and omp, npm for Claude Code, Codex and OpenCode, and Google's platform-specific manifest for Antigravity (`agy`). An offer is not necessarily installable: it needs a suitable artifact and checksum, and the Updates screen does not offer an install action for undetected harnesses. Omp has compatibility probes, other harnesses are configured for changelog review only, and app activation has a separate provenance requirement.

```mermaid
flowchart LR
  F["Release feeds<br/>GitHub, npm, Antigravity manifest"] --> S["Stage new version<br/>side by side"]
  S --> G{"Harness compatibility checks<br/>App provenance before activation"}
  G -->|"eligible"| SW["Swap when idle<br/>Keep previous managed version, if any"]
  G -->|"compatibility hold"| H["Hold and show report"]
  G -->|"required proof fails"| R["Reject activation"]
```

## Omp compatibility gates

| Check | Harmful if |
| --- | --- |
| Tool schemas (old vs new) | A tool the app uses is removed, a field it uses disappears, or a used tool gains a required field |
| Session format version | It changes and the adapter has no migration for it |
| Config schema | A key the app writes is removed or renamed |
| RPC protocol version | It changes in a way the omp adapter doesn't support |
| Adapter contract tests | Round trip of golden sessions no longer matches |
| Changelog | The `smol` role flags a breaking or removed entry |

Harmful checks and checks that could not run both hold the update. The report distinguishes them. A user can retry the checks, update anyway, pin the current version, or skip the offered version and older ones. The override applies only to compatibility checks; it cannot bypass mandatory artifact verification. The app product does not run these compatibility probes.

## Rules

- An activation waits for running turns to finish; an app restart also checks for local running work. New harness sessions use the activated installation.
- Rollback needs a previous managed version; the initial activation does not register the original launcher or system harness as a previous managed version.
- App updates must prove where they came from before swapping: a Sigstore build attestation from the project's `nightly.yml` workflow on `main` (see below), or a signature by a key in `updater.trusted_keys`
- Archive entry parents must be real directories, not symlinks; safe links within the payload remain supported. Staged executables must resolve inside the payload.
- Peers with different app versions can still be compatible if they share the required protocol versions. The Updates screen's Peers section shows version standing and protocol compatibility separately.
- The app never patches omp or changes omp's tools. New behavior ships as new tools (RPC host tools or app hosted MCP servers)

## App channels

`updater.channel` picks which app builds the updater offers; the Updates screen switches it.

| Channel | Offers |
| --- | --- |
| `stable` (default) | Newer non-prerelease versions only; the channel setting does not imply stable assets have been published |
| `nightly` | Also considers GitHub prereleases. `ci.yml` publishes one for every pull request merged into `main` once that run's CI has passed, versioned `X.Y.(Z+1)-nightly.<ci run number>` from workspace version `X.Y.Z`. |

Switching back to stable never downgrades: the nightly build stays until a newer release.

Each nightly or stable release carries `omgui-<platform>.tar.gz` (`omgui`, `omgui-sandbox-stub`, and `omgui-netd` at the root; `.exe` on Windows), its `.sha256`, and `.sigstore.json`. `ci.yml`'s `publish` job calls `nightly.yml`, which creates the keyless attestation with `actions/attest`, checks it with `gh attestation verify`, then publishes. For a called workflow the certificate names the called file, so the identity stays `nightly.yml`; the job attests only in this repository, since any public repository could call the workflow. The app verifies the bundle offline against Sigstore's embedded public-good trust root and requires the certificate identity `https://github.com/MrGreenGaming14/omgui/.github/workflows/nightly.yml@refs/heads/main` (while also continuing to accept `https://github.com/MrGreenGaming14/omp-gui/.github/workflows/nightly.yml@refs/heads/main` for pre-rename builds) from issuer `https://token.actions.githubusercontent.com`, and that the attested statement covers the artifact's SHA-256. The workflow keeps the newest 10 nightlies.

## App handoff

An app swap records the selected version in `updates/versions/app/active.json` under the app data directory and requests a restart. On desktop startup (after bridge subcommand handling), the launcher starts a newer active build if its staged payload contains the app executable, passes the same arguments, and sets `OMGUI_UPDATE_HANDOFF=1` to avoid a second handoff. The child remembers the launcher in `OMGUI_LAUNCHER`; restart returns through that launcher with both variables cleared. A rolled-back managed build can still be newer than the launcher; when it isn't, the launcher itself runs. Version activation does not restore a prior snapshot of user data.
