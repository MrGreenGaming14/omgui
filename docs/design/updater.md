# Updater

The updater watches the app, omp and every harness the adapters use. It installs a new omp only after checking that nothing the app depends on broke.

```mermaid
flowchart LR
  F["Release feeds<br/>GitHub, npm"] --> S["Stage new version<br/>side by side"]
  S --> G{"Gate checks"}
  G -->|"clean"| SW["Swap between sessions<br/>keep old for rollback"]
  G -->|"harmful"| H["Hold and show report"]
```

## Gate checks

| Check | Harmful if |
| --- | --- |
| Tool schemas (old vs new) | A tool the app uses is removed, or a field it uses is renamed or made required |
| Session format version | It changes and the adapter has no migration for it |
| Config schema | A key the app writes is removed or renamed |
| RPC protocol version | It changes in a way the omp adapter doesn't support |
| Adapter contract tests | Round trip of golden sessions no longer matches |
| Changelog | The `smol` role flags a breaking or removed entry |

Additions and fixes pass. Anything harmful holds the update and shows the diff, with options to update anyway, pin the current version, or wait.

## Rules

- Updates apply between sessions, never mid turn
- The previous version stays installed for one click rollback
- App updates must prove where they came from before swapping: a Sigstore build attestation from the project's `nightly.yml` workflow on `main` (see below), or a signature by a key in `updater.trusted_keys`
- Archive entry parents must be real directories, not symlinks; safe links within the payload remain supported. Staged executables must resolve inside the payload.
- Peers on different versions still talk through versioned ALPNs, and the Peers list shows who is behind
- The app never patches omp or changes omp's tools. New behavior ships as new tools (RPC host tools or app hosted MCP servers)

## App channels

`updater.channel` picks which app builds the updater offers; the Updates screen switches it.

| Channel | Offers |
| --- | --- |
| `stable` (default) | Tagged releases |
| `nightly` | GitHub prereleases too: `.github/workflows/nightly.yml` publishes one for every push to `main`, versioned `X.Y.(Z+1)-nightly.<run>` so it sorts above the current release and below the next |

Switching back to stable never downgrades: the nightly build stays until a newer release.

Each nightly release carries `omgui-<platform>.tar.gz` (`omgui` and `omgui-sandbox-stub` at the root), its `.sha256`, and `.sigstore.json`. The workflow creates the attestation with `actions/attest` (keyless: a short-lived Fulcio certificate for the workflow run, logged in Rekor), checks it with `gh attestation verify`, then publishes. The app verifies the bundle offline against Sigstore's embedded public-good trust root and requires the certificate identity `https://github.com/MrGreenGaming14/omp-gui/.github/workflows/nightly.yml@refs/heads/main` from issuer `https://token.actions.githubusercontent.com`, and that the attested statement names the artifact's SHA-256. No signing secret exists to leak or rotate. The workflow keeps the newest 10 nightlies.

## App handoff

An app swap only records the new version in `updates/versions/app/active.json`. At launch, before anything else, the app looks there: if the active version is newer than the running build and its staged payload has the app executable, it starts that executable with the same arguments (`exec` on Unix, spawn and exit on Windows) and sets `OMGUI_UPDATE_HANDOFF=1` so the child never hands off again. An older active version (a rollback to the installed build) runs the installed build.
