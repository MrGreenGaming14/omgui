# Update Oh My GUI

[Documentation index](README.md) · [Install and verify a download](install.md)

Open **Updates** from the command palette, or run **Check for updates** there to open the screen and refresh the feeds. The screen also has **Check all** and a **Check** button on each product row. Expand a row to see its versions, release notes, and any verification or compatibility report.

## Choose an app channel

Under **App channel**, **Stable** (the default) only offers newer non-prerelease builds. **Nightly** also considers prereleases, which may contain changes that haven't been through release acceptance. See [Install](install.md) for the published platforms and downloads. A Stable setting does not imply a stable build is available. Switching from **Nightly** to **Stable** changes future offers; it does not downgrade the running build. This picker affects Oh My GUI, not the harness feeds.

## Update the app

1. On the **Oh My GUI** row, choose **Download `<version>`**. Updates stage a separate copy; they don't overwrite the executable you started with. The download needs a matching platform archive and checksum.
2. Expand the row and look at **Signature**. Downloading checks the build proof; **Verify signature** repeats that check. A matching checksum alone is not proof of origin. Activation requires either a valid build attestation from the project's trusted nightly workflow on `main`, or a signature from an explicitly configured trusted key. Do not install a download with a missing or rejected proof. For manual downloads follow the [checksum and attestation steps in Install](install.md).
3. Choose **Install `<version>` and restart**. The app verifies proof at activation and restarts into the update. A running turn can defer the swap, and the app can wait for local work to finish before restarting. If you see **Restart now**, use it once work can stop. After restart, reopen **Updates** and confirm the version on the **Oh My GUI** row.

## Harness compatibility checks

The harness rows are separate from app updates. For an installed `omp` with an available package, choose **Download `<version>`**, then **Run gate checks**. The report covers tool schemas, session format, config schema, RPC protocol, adapter contract tests, and release notes. The app itself does not run these harness checks. Other harness rows can show feed and installation status without having a usable in-app update; don't treat an offer as proof that a package is installable.

Antigravity sessions the app starts run `agy` with its own auto-update turned off, so its updates come from the Antigravity row; `agy` run outside the app still updates itself.

If checks pass, the updater tries to swap automatically; if a swap is pending, the row can show **Swap to `<version>`**. New sessions use the new harness after the swap. If a check finds a problem or couldn't run, expand the held row and read the report before deciding:

- **Run gate checks again** retries a staged offer.
- **Pin `<current>`** stays on the current version until **Unpin**.
- **Skip `<offered>`** skips that version and older offers until a newer one appears or you choose **Stop skipping**.
- **Update anyway to `<offered>`** overrides a compatibility hold, not required download integrity or build-proof checks. Prefer retrying or skipping if you cannot assess the risk.

## Roll back or recover manually

When a prior updater-managed version is recorded, the product row shows **Roll back to `<version>`**. Finish running work first and retry if rollback was deferred. An app rollback restarts through the original launcher; a harness rollback applies to new sessions. Check the actual version afterward. The first managed update does not turn your manually installed executable into a managed rollback slot, so you may not see the button. Rollback changes the selected binaries, not your settings, history, or other data.

If the app cannot start, rollback is unavailable, or the version after restart is not the one you intended:

1. Fully quit the app (including its tray instance if present) and [back up your data](data.md). Keep the original launcher and its companions together until you have a working replacement.
2. Follow [Install](install.md) to verify a known-good release. Extract all three executables together into a separate folder. If a newer managed build keeps starting instead, with the app fully quit, rename the app's `updates/` directory inside its data directory to set it aside, then launch the verified copy. This also sets aside managed harness versions and updater state; check which harness executable is selected afterward. Do not delete the rest of the app data or the harness's own data.
3. Confirm the app and harness versions and check that your project and history still open. If the failure persists, see [Troubleshooting](troubleshooting.md). Do not overwrite a backed-up copy or assume a previous app can read all data written by a later one.
