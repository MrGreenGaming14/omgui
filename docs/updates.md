# Update Oh My GUI

[Documentation index](README.md) · [Install and verify a download](install.md)

Open **Updates** and select **Check all** to refresh the feeds. Expand a row to see its versions, release notes, and any compatibility report.

## Choose an app channel

Under **App release channel**, **Stable** (the default) only offers newer non-prerelease builds. **Nightly** also considers prereleases, which may contain changes that haven't been through release acceptance. See [Install](install.md) for the published platforms and downloads. A Stable setting does not imply a stable build is available. Switching from **Nightly** to **Stable** changes future offers; it does not downgrade the running build. This picker affects Oh My GUI, not the harness feeds.

## Update the desktop

1. On the **Oh My GUI** row, choose **Download `<version>`**. The app checks the checksum and authenticates the release before staging it alongside your current installation.
2. Finish any work in active sessions, then select **Install `<version>` and restart** and confirm. The app verifies the download again, shuts down active sessions, and starts the new build without replacing the executable you launched.
3. After restart, reopen **Updates** and confirm the version on the **Oh My GUI** row.

Each build runs from its own folder, so on Windows the app sets a fixed AppUserModelID for its windows. The relaunched build uses the same ID as the launcher you started, which keeps every updated version on one taskbar button. A pin created from the running window points at the original launcher and its icon, so it survives later updates; pins made before this version or in Explorer should be recreated by pinning the running window again.

Activation requires either a valid build attestation from the project's trusted release workflow on `main` or a signature from an explicitly configured trusted key. A matching checksum alone is not proof of origin. For manual downloads, follow the [checksum and attestation steps in Install](install.md).

## Upgrade from the previous desktop

Older builds with in-app updates can install the newer authenticated Linux or Windows x64 archive through their existing **Updates** screen. They hand off to the Electron desktop after restart. If your build cannot authenticate or install the release, do not bypass verification: quit the old app, [back up your data](data.md), and [verify and extract the full archive](install.md) into a separate folder before launching it. Do not copy just the executable.

The new desktop opens your existing app data. If an older installation still uses the sibling `loa` folder and no `omgui` folder exists, the desktop renames `loa` to `omgui` on first start. It does not merge two existing folders. Harness binaries managed by the previous desktop are not automatically selected by Electron; install the harness separately or [configure a trusted existing executable](troubleshooting.md).

There is no Electron release for other platforms. On Linux, the archive needs an executable filesystem and a Chromium-compatible sandbox policy. If the system prevents sandboxed startup, use the distribution's supported sandbox configuration rather than passing `--no-sandbox`.

## Harness compatibility checks

The harness rows are separate from app updates. For an installed harness with an available package, choose **Download `<version>`**, then **Check and install `<version>`**. Close active sessions first. New sessions use the updated harness only after compatibility checks pass. If a check finds a problem or could not run, expand the held row and read its report before retrying.

Antigravity sessions the app starts run `agy` with its own auto-update turned off, so its updates come from the Antigravity row; `agy` run outside the app still updates itself.

## Roll back or recover manually

If the app cannot start or the version after restart is not the one you intended:

1. Fully quit the app (including its tray instance if present) and [back up your data](data.md). Keep the original app directory intact until you have a working replacement.
2. Follow [Install](install.md) to verify a known-good release. Extract the complete archive into a separate folder. If the launcher keeps handing off to the newer build, with the app fully quit, rename `electron-updates/versions/app/active.json` inside your data directory to set that selection aside. For a pre-Electron launcher, the selection is in `updates/versions/app/active.json`. This does not roll back any settings or history. Launch the verified copy.
3. Confirm the app and harness versions and check that your project and history still open. If the failure persists, see [Troubleshooting](troubleshooting.md). Do not overwrite a backed-up copy or assume a previous app can read all data written by a later one.
